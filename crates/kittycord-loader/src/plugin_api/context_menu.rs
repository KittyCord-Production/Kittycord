// Live native injection of `equicord.ui.contextMenus` items into Phoenix's popup context menus
// via `Menu::from_entries` (user, channel, guild, search, image, role, and overflow menus) and
// `Vec<MenuEntry>::extend` (chat message right-click with quick-reactions header bar and `...`
// More button). Uses string and call-graph anchors (no hex byte signatures).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use serde_json::json;

use crate::api::SharedString;
use crate::api::gateway::{self, Verdict};
use crate::bridge;
use crate::components::gpui;
#[cfg(target_arch = "aarch64")]
use crate::log;
use crate::plugin_api::extensions;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow::{self, Holder, Returns, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Bounded, Callees, Follow, Image, Own, Slots, Survivors, choose};
use crate::utils::ops::{self, Compared, Flags, Mem, Op, Operand, Target};

const ENTRY_LIMIT: usize = 0x400;
const ITEM_OFFSET: usize = 0x20;
const SUBMENU_ITEM_OFFSET: usize = 0x30;
const ITEM_LABEL_OFFSET: usize = 0x90;
const ITEM_ID_OFFSET: usize = 0xa8;
const ITEM_ICON_NAME_TAG: u64 = 5;
const ITEM_LEADING_ICON_OFFSET: usize = 0x8;
const MAX_INJECTED_ITEMS: usize = 24;
const MAX_LABEL_BYTES: usize = 256;
const MAX_SUBMENU_DEPTH: u8 = 4;
const MOST_LABELS_PER_ROW: usize = 8;
pub const OPEN_EVENT: &str = "equicord:context-menu-open";
pub const PATCH_EVENT: &str = "equicord:context-menu-patch";
// Menus are rebuilt on every frame they are open, so a new opening is a new context or a pause in the builds.
const OPENING_GAP: Duration = Duration::from_millis(500);

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Targets {
    pub menu_from_entries: usize,
    pub menu_extend: Result<(usize, Vec<usize>), String>,
    pub extend_takes_iter: bool,
    pub chat_message_menu: Option<usize>,
    pub join_menu_groups: usize,
    pub grow_one: usize,
    pub menu_item_new: usize,
    pub entry_size: usize,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
#[derive(Clone, Copy, Debug)]
struct Leyline {
    row_new: usize,
    grow: usize,
    size: usize,
    danger: usize,
    check: Option<usize>,
    submenu_flag: Option<usize>,
    submenu_rows: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
struct Header {
    rows: usize,
    click: usize,
    reserve: usize,
    row_new: usize,
    size: usize,
    icon: usize,
}

#[repr(C, align(8))]
struct LeylineRow([u8; LEYLINE_ROW_LIMIT]);

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeylineAction {
    Click(usize),
    Submenu(usize),
}

const LEYLINE_ROW_LIMIT: usize = 0x800;
const LEYLINE_ID_PREFIX: &str = "equicord-menu-";

static MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static MENU_EXTEND_TRAMP: AtomicUsize = AtomicUsize::new(0);
static TEXTAREA_MENU: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static GUILD_CLICK_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static LEYLINE: std::sync::OnceLock<Leyline> = std::sync::OnceLock::new();
static EXTEND_RETURNS: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
static EXTEND_TAKES_ITER: AtomicBool = AtomicBool::new(false);
static LEYLINE_ACTIONS: Mutex<Vec<LeylineAction>> = Mutex::new(Vec::new());
#[cfg(target_arch = "x86_64")]
static GUILD_SUBMENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static HEADER: std::sync::OnceLock<Header> = std::sync::OnceLock::new();
static HEADER_ROWS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static HEADER_CLICK_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SELECTION_OFFSET: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static MESSAGE_SELECTION: std::cell::Cell<Option<(u64, u64, String)>> = const { std::cell::Cell::new(None) };
}
static CHAT_MSG_MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static GROW_ONE: AtomicUsize = AtomicUsize::new(0);
static MENU_ITEM_NEW: AtomicUsize = AtomicUsize::new(0);
static ENTRY_STRIDE: AtomicUsize = AtomicUsize::new(0);
static HARVESTED_CLOCK_ICON: AtomicU16 = AtomicU16::new(0xffff);
/// Dynamically harvested `(offset << 8) | byte_value` for Phoenix's red Danger menu item flag
/// (diffed from live native `"Report Message"` / `"Delete Message"` / `"Leave Server"` items).
static HARVESTED_DANGER_BYTE: AtomicUsize = AtomicUsize::new(0);
static GUILD_MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CHANNEL_MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static GDM_MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static USER_MENU_TRAMP: AtomicUsize = AtomicUsize::new(0);
static LAST_MENU_CONTEXT: Mutex<Option<(extensions::LiveUiContext, MenuDetails)>> = Mutex::new(None);
static MENU_HINT: Mutex<Option<(&'static str, Instant)>> = Mutex::new(None);
static LEARNED_MENUS: Mutex<Vec<(Vec<String>, &'static str)>> = Mutex::new(Vec::new());

fn hint_menu(target: &'static str) {
    *MENU_HINT.lock().unwrap_or_else(|e| e.into_inner()) = Some((target, Instant::now()));
}

fn learned_menu(labels: &[String]) -> Option<&'static str> {
    let mut learned = LEARNED_MENUS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, target)) = learned.iter().find(|(known, _)| known.as_slice() == labels) {
        return Some(target);
    }
    let (target, at) = MENU_HINT.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    if at.elapsed() > Duration::from_secs(2) || labels.is_empty() {
        return None;
    }
    if learned.len() >= 64 {
        learned.remove(0);
    }
    learned.push((labels.to_vec(), target));
    Some(target)
}
static CHAT_MSG_AUTHOR_FOR_MSG: AtomicU64 = AtomicU64::new(0);
static CHAT_MSG_AUTHOR: AtomicU64 = AtomicU64::new(0);
static LAST_GDM_CHANNEL_ID: AtomicU64 = AtomicU64::new(0);

// Patches run on the UI thread on every frame the menu is open, and can see their own output again.
pub type NavContextMenuPatchCallback = fn(&mut Vec<Vec<MenuChild>>, &extensions::LiveUiContext);
pub type GlobalContextMenuPatchCallback = fn(&str, &mut Vec<Vec<MenuChild>>, &extensions::LiveUiContext);

pub type MenuRowCallback = fn(&extensions::LiveUiContext);

static NAV_PATCHES: Mutex<Vec<(String, NavContextMenuPatchCallback)>> = Mutex::new(Vec::new());
static GLOBAL_PATCHES: Mutex<Vec<GlobalContextMenuPatchCallback>> = Mutex::new(Vec::new());
static PATCH_ACTIONS: Mutex<Vec<(String, MenuRowCallback)>> = Mutex::new(Vec::new());

#[derive(Clone, Default, PartialEq)]
struct MenuDetails {
    selection: Option<String>,
    subject: Option<(&'static str, u64)>,
}

impl MenuDetails {
    fn add_to(&self, payload: &mut serde_json::Value) {
        if let Some(text) = &self.selection {
            payload["selectedText"] = json!(text);
        }
        if let Some((field, id)) = self.subject {
            payload[field] = json!(id.to_string());
        }
    }
}

struct Opening {
    ctx: [u64; 4],
    details: MenuDetails,
    seen: Instant,
    answers: serde_json::Value,
}

static OPENINGS: Mutex<Option<HashMap<String, Opening>>> = Mutex::new(None);
static PATCH_OPENINGS: Mutex<Option<HashMap<String, Opening>>> = Mutex::new(None);

#[derive(Clone)]
#[allow(dead_code)]
pub struct MenuChild {
    pub id: Option<String>,
    pub label: Option<String>,
    entry: MenuEntry,
}

impl MenuChild {
    fn read(entry: MenuEntry) -> MenuChild {
        // SAFETY: a `MenuEntry` starts with its tag and holds a whole item for the tags matched here.
        let (id, label) = unsafe {
            let item = match entry.0.as_ptr().cast::<u64>().read_unaligned() {
                2 => Some(entry.0.as_ptr().add(ITEM_OFFSET)),
                0 | 1 | 3 => Some(entry.0.as_ptr().add(SUBMENU_ITEM_OFFSET)),
                _ => None,
            };
            (
                item.and_then(|item| read_shared_string(item.add(ITEM_ID_OFFSET))),
                item.and_then(|item| read_shared_string(item.add(ITEM_LABEL_OFFSET))),
            )
        };
        MenuChild { id, label, entry }
    }

    /// A row of your own for a patch. `meta` takes the `danger`, `checked`, `radio` and `icon` keys of TS rows.
    #[allow(dead_code)]
    pub fn item(id: &str, label: &str, meta: &serde_json::Value, run: MenuRowCallback) -> Option<MenuChild> {
        let item_new = MENU_ITEM_NEW.load(Ordering::Relaxed);
        if item_new == 0 {
            return None;
        }
        let mut actions = PATCH_ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
        actions.retain(|(other, _)| other != id);
        actions.push((id.to_owned(), run));
        // SAFETY: `item_new` is the located row constructor.
        let entry = unsafe { build_action_entry(item_new, "", "", id, label, meta) };
        Some(MenuChild {
            id: Some(id.to_owned()),
            label: Some(label.to_owned()),
            entry,
        })
    }
}

#[allow(dead_code)]
pub fn add_context_menu_patch(nav_ids: &[&str], patch: NavContextMenuPatchCallback) {
    let mut patches = NAV_PATCHES.lock().unwrap_or_else(|e| e.into_inner());
    for nav_id in nav_ids {
        if !patches
            .iter()
            .any(|(other, added)| other == nav_id && std::ptr::fn_addr_eq(*added, patch))
        {
            patches.push(((*nav_id).to_owned(), patch));
        }
    }
}

#[allow(dead_code)]
pub fn add_global_context_menu_patch(patch: GlobalContextMenuPatchCallback) {
    let mut patches = GLOBAL_PATCHES.lock().unwrap_or_else(|e| e.into_inner());
    if !patches.iter().any(|added| std::ptr::fn_addr_eq(*added, patch)) {
        patches.push(patch);
    }
}

#[allow(dead_code)]
pub fn remove_context_menu_patch(nav_ids: &[&str], patch: NavContextMenuPatchCallback) -> Vec<bool> {
    let mut patches = NAV_PATCHES.lock().unwrap_or_else(|e| e.into_inner());
    nav_ids
        .iter()
        .map(|nav_id| {
            let before = patches.len();
            patches.retain(|(other, added)| other != nav_id || !std::ptr::fn_addr_eq(*added, patch));
            patches.len() != before
        })
        .collect()
}

#[allow(dead_code)]
pub fn remove_global_context_menu_patch(patch: GlobalContextMenuPatchCallback) -> bool {
    let mut patches = GLOBAL_PATCHES.lock().unwrap_or_else(|e| e.into_inner());
    let before = patches.len();
    patches.retain(|added| !std::ptr::fn_addr_eq(*added, patch));
    patches.len() != before
}

/// The group of rows that holds one of `ids`. Rows inside a submenu are not searched.
#[allow(dead_code)]
pub fn find_group_children_by_child_id<'a>(
    ids: &[&str],
    children: &'a mut [Vec<MenuChild>],
    match_substring: bool,
) -> Option<&'a mut Vec<MenuChild>> {
    children.iter_mut().find(|group| {
        group.iter().filter_map(|child| child.id.as_deref()).any(|child| {
            ids.iter().any(|id| {
                if match_substring {
                    child.contains(id)
                } else {
                    child == *id
                }
            })
        })
    })
}

fn patch_menu(target: &str, entries: &mut Vec<MenuEntry>, ctx: &extensions::LiveUiContext) -> bool {
    let nav: Vec<_> = NAV_PATCHES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(nav_id, _)| target_matches_menu(target, nav_id))
        .map(|&(_, patch)| patch)
        .collect();
    let global = GLOBAL_PATCHES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if nav.is_empty() && global.is_empty() {
        return false;
    }
    let mut groups = vec![Vec::new()];
    for entry in entries.drain(..) {
        // SAFETY: a `MenuEntry` starts with its tag, 4 is a separator.
        if unsafe { entry.0.as_ptr().cast::<u64>().read_unaligned() } == 4 {
            groups.push(Vec::new());
        } else if let Some(group) = groups.last_mut() {
            group.push(MenuChild::read(entry));
        }
    }
    for patch in nav {
        if catch_unwind(AssertUnwindSafe(|| patch(&mut groups, ctx))).is_err() {
            crate::log(&format!("context_menu: a patch for {target} panicked"));
        }
    }
    for patch in global {
        if catch_unwind(AssertUnwindSafe(|| patch(target, &mut groups, ctx))).is_err() {
            crate::log(&format!("context_menu: a global patch panicked on {target}"));
        }
    }
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !entries.is_empty() {
            entries.push(separator_entry());
        }
        entries.extend(group.into_iter().map(|child| child.entry));
    }
    true
}

/// Asks the TS plugins with patches for this menu once per opening and lays the rows out as they answered.
fn js_patch_menu(
    target: &str,
    entries: &mut Vec<MenuEntry>,
    ctx: &extensions::LiveUiContext,
    details: &MenuDetails,
) -> bool {
    if !gateway::has_before(PATCH_EVENT) {
        return false;
    }
    // SAFETY: a `MenuEntry` starts with its tag, 4 is a separator.
    let is_separator = |entry: &MenuEntry| unsafe { entry.0.as_ptr().cast::<u64>().read_unaligned() } == 4;
    let children: Vec<MenuChild> = entries.iter().map(|&entry| MenuChild::read(entry)).collect();
    let key = [ctx.channel_id, ctx.guild_id, ctx.user_id, ctx.message_id];
    let now = Instant::now();
    let known = PATCH_OPENINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get_mut(target)
        .filter(|opening| {
            opening.ctx == key && opening.details == *details && now.duration_since(opening.seen) < OPENING_GAP
        })
        .map(|opening| {
            opening.seen = now;
            opening.answers.clone()
        });
    let answers = known.unwrap_or_else(|| {
        let mut groups = vec![Vec::new()];
        for (index, (entry, child)) in entries.iter().zip(&children).enumerate() {
            if is_separator(entry) {
                groups.push(Vec::new());
            } else if let Some(group) = groups.last_mut() {
                group.push(json!({ "id": child.id, "label": child.label, "native": index }));
            }
        }
        let mut navs = vec![target];
        navs.extend(nav_ids(target));
        let mut payload = json!({ "navId": target, "navIds": navs, "children": groups });
        for (name, id) in [
            ("channelId", ctx.channel_id),
            ("guildId", ctx.guild_id),
            ("userId", ctx.user_id),
            ("messageId", ctx.message_id),
        ] {
            if id != 0 {
                payload[name] = json!(id.to_string());
            }
        }
        details.add_to(&mut payload);
        let layout = match gateway::local(PATCH_EVENT, payload.to_string()) {
            Some(Verdict::Replace(next)) => serde_json::from_str::<serde_json::Value>(&next)
                .map(|mut next| next["children"].take())
                .unwrap_or_default(),
            _ => serde_json::Value::Null,
        };
        let natives: Vec<_> = children.iter().map(|child| json!([child.id, child.label])).collect();
        let answers = json!({ "children": layout, "natives": natives });
        PATCH_OPENINGS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(
                target.to_owned(),
                Opening {
                    ctx: key,
                    details: details.clone(),
                    seen: now,
                    answers: answers.clone(),
                },
            );
        answers
    });
    let Some(groups) = answers["children"].as_array() else {
        return false;
    };
    let item_new = MENU_ITEM_NEW.load(Ordering::Relaxed);
    let mut free: Vec<Option<MenuEntry>> = entries.drain(..).map(Some).collect();
    let mut added = 0;
    for group in groups.iter().filter_map(serde_json::Value::as_array) {
        let mut rows = Vec::new();
        for row in group {
            if let Some(index) = row["native"].as_u64() {
                // Rows are found again by what they showed, as a menu can be patched twice.
                let native = &answers["natives"][index as usize];
                let (id, label) = (native[0].as_str(), native[1].as_str());
                let found = free.iter().zip(&children).position(|(entry, child)| {
                    entry.as_ref().is_some_and(|entry| !is_separator(entry))
                        && child.id.as_deref() == id
                        && (child.label.as_deref() == label || child.label.as_deref() == row["label"].as_str())
                });
                let Some((at, mut entry)) = found.and_then(|at| Some((at, free[at].take()?))) else {
                    continue;
                };
                // SAFETY: a `MenuEntry` starts with its tag and holds a whole item for the tags matched here.
                let item = match unsafe { entry.0.as_ptr().cast::<u64>().read_unaligned() } {
                    2 => Some(ITEM_OFFSET),
                    0 | 1 | 3 => Some(SUBMENU_ITEM_OFFSET),
                    _ => None,
                };
                if let Some(item) = item
                    && let Some(text) = row["label"].as_str().filter(|text| {
                        !text.is_empty() && (Some(*text) != children[at].label.as_deref() || row["color"].is_string())
                    })
                {
                    // SAFETY: the label is a SharedString the row owns. Phoenix frees the new one with the row. The
                    // old one gives up its count unless it is the last, which is leaked as there is no free here.
                    unsafe {
                        let at = entry.0.as_mut_ptr().add(item + ITEM_LABEL_OFFSET);
                        let [tag, arc, _] = at.cast::<[usize; 3]>().read_unaligned();
                        if tag as u8 == crate::api::ARC_TAG {
                            let _ = AtomicUsize::from_ptr(arc as *mut usize).try_update(
                                Ordering::Release,
                                Ordering::Relaxed,
                                |count| (count > 1).then(|| count - 1),
                            );
                        }
                        at.cast::<SharedString>()
                            .write_unaligned(gpui::menu_label::label(text, row));
                    }
                }
                rows.push(entry);
                continue;
            }
            let (Some(owner), Some(id), Some(label)) = (
                row["owner"].as_str(),
                row["id"].as_str(),
                row["label"].as_str().map(str::trim).filter(|label| !label.is_empty()),
            ) else {
                continue;
            };
            if item_new == 0 || added >= MAX_INJECTED_ITEMS {
                continue;
            }
            added += 1;
            let submenu = row["children"].as_array().is_some_and(|c| !c.is_empty());
            // SAFETY: `item_new` is the located row constructor.
            rows.push(unsafe {
                if submenu {
                    build_submenu_entry(item_new, target, owner, id, "", 0, label, row)
                } else {
                    build_action_entry(item_new, target, owner, id, label, row)
                }
            });
        }
        if rows.is_empty() {
            continue;
        }
        if !entries.is_empty() {
            entries.push(separator_entry());
        }
        entries.extend(rows);
    }
    true
}

#[repr(C)]
struct RawVecMenuEntry {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct MenuEntry([u8; ENTRY_LIMIT]);

unsafe extern "C" fn noop_drop(_: *mut c_void) {}

#[repr(C)]
struct MenuAction {
    target: String,
    owner: String,
    id: String,
    label: String,
    value: Option<String>,
}

#[repr(C)]
struct RcMenuCallback {
    strong: usize,
    weak: usize,
    action: MenuAction,
}

#[repr(C)]
struct MenuCallbackVtable {
    drop: unsafe extern "C" fn(*mut c_void),
    size: usize,
    align: usize,
    call_once: *const c_void,
    call_mut: *const c_void,
    call: *const c_void,
}

// SAFETY: contains only immutable function pointers and layout constants.
unsafe impl Sync for MenuCallbackVtable {}

#[repr(C)]
struct SubmenuAction {
    target: String,
    owner: String,
    id: String,
    path: String,
    depth: u8,
}

#[repr(C)]
struct RcSubmenuCallback {
    strong: usize,
    weak: usize,
    action: SubmenuAction,
}

static MENU_CALLBACK_VTABLE: MenuCallbackVtable = MenuCallbackVtable {
    drop: noop_drop,
    size: size_of::<MenuAction>(),
    align: align_of::<MenuAction>(),
    call_once: on_menu_click as *const c_void,
    call_mut: on_menu_click as *const c_void,
    call: on_menu_click as *const c_void,
};

static SUBMENU_CALLBACK_VTABLE: MenuCallbackVtable = MenuCallbackVtable {
    drop: noop_drop,
    size: size_of::<SubmenuAction>(),
    align: align_of::<SubmenuAction>(),
    call_once: SUBMENU_CALL,
    call_mut: SUBMENU_CALL,
    call: SUBMENU_CALL,
};

#[cfg(target_arch = "aarch64")]
const SUBMENU_CALL: *const c_void = eq_submenu_call_entry as *const c_void;
#[cfg(target_arch = "x86_64")]
const SUBMENU_CALL: *const c_void = eq_submenu_call_x86 as *const c_void;

#[cfg(target_arch = "x86_64")]
extern "C" fn eq_submenu_call_x86(
    out: *mut RawVecMenuEntry,
    action: *const SubmenuAction,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut RawVecMenuEntry {
    eq_submenu_call_detour(action, out);
    out
}

fn snapshotted_menu_context() -> (extensions::LiveUiContext, MenuDetails) {
    LAST_MENU_CONTEXT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| (extensions::live_context(), MenuDetails::default()))
}

unsafe extern "C-unwind" fn on_menu_click(action: *const MenuAction, _window: *mut c_void, _app: *mut c_void) {
    if action.is_null() {
        return;
    }
    // SAFETY: action points inside a leaked RcMenuCallback.
    let act = unsafe { &*action };
    let (ctx, details) = snapshotted_menu_context();
    if act.owner.is_empty() {
        let run = PATCH_ACTIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find_map(|(id, run)| (*id == act.id).then_some(*run));
        if run.is_some_and(|run| catch_unwind(AssertUnwindSafe(|| run(&ctx))).is_err()) {
            crate::log(&format!("context_menu: the {} row panicked", act.id));
        }
        return;
    }
    if act.owner == crate::plugin_api::chat_buttons::MENU_OWNER {
        crate::plugin_api::chat_buttons::toggle(&act.id);
        return;
    }
    let mut payload = json!({
        "slot": "context_menu",
        "target": act.target,
        "owner": act.owner,
        "id": act.id,
        "label": act.label,
    });
    details.add_to(&mut payload);
    if act.value.is_none()
        && let Some((_, id)) = details.subject
    {
        payload["value"] = json!(id.to_string());
    }
    if let Some(value) = &act.value {
        payload["value"] = json!(value);
    }
    if ctx.message_id != 0 {
        payload["messageId"] = json!(ctx.message_id.to_string());
    }
    if ctx.channel_id != 0 {
        payload["channelId"] = json!(ctx.channel_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = json!(ctx.guild_id.to_string());
    }
    if ctx.user_id != 0 {
        payload["userId"] = json!(ctx.user_id.to_string());
    }
    crate::plugin_api::extensions::add_click_modifiers(&mut payload);
    bridge::dispatch_event("equicord:context-menu-click", payload);
}

/// The click callback of one row, one per label the row has shown, so rows that differ only in their label report
/// their own. A row keeps its newest `MOST_LABELS_PER_ROW` labels, the oldest callback is relabeled past that.
fn callback_for(target: &str, owner: &str, id: &str, label: &str, value: Option<&str>) -> *const RcMenuCallback {
    #[allow(clippy::type_complexity)]
    static CACHE: Mutex<Option<HashMap<(String, String, String, Option<String>), Vec<usize>>>> = Mutex::new(None);
    let key = (
        target.to_owned(),
        owner.to_owned(),
        id.to_owned(),
        value.map(str::to_owned),
    );
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let callbacks = guard.get_or_insert_with(HashMap::new).entry(key).or_default();
    // SAFETY: every cached pointer is a leaked RcMenuCallback owned for process lifetime, and menus are built and
    // clicked on the one UI thread, so nothing reads an action while its label is replaced.
    unsafe {
        let known = callbacks
            .iter()
            .position(|&ptr| (*(ptr as *const RcMenuCallback)).action.label == label);
        let reused = match known {
            Some(at) => Some(callbacks.remove(at)),
            None if callbacks.len() >= MOST_LABELS_PER_ROW => Some(callbacks.remove(0)),
            None => None,
        };
        if let Some(ptr) = reused {
            let cb = ptr as *mut RcMenuCallback;
            if (*cb).strong < (1usize << 30) {
                (*cb).strong = 1usize << 40;
            }
            if (*cb).action.label != label {
                (*cb).action.label = label.to_owned();
            }
            callbacks.push(ptr);
            return cb;
        }
    }
    let boxed = Box::new(RcMenuCallback {
        strong: 1usize << 40,
        weak: 1,
        action: MenuAction {
            target: target.to_owned(),
            owner: owner.to_owned(),
            id: id.to_owned(),
            label: label.to_owned(),
            value: value.map(str::to_owned),
        },
    });
    let ptr = Box::into_raw(boxed);
    callbacks.push(ptr as usize);
    ptr
}

fn submenu_callback_for(target: &str, owner: &str, id: &str, path: &str, depth: u8) -> *const RcSubmenuCallback {
    #[allow(clippy::type_complexity)]
    static CACHE: Mutex<Option<HashMap<(String, String, String, String, u8), usize>>> = Mutex::new(None);
    let key = (
        target.to_owned(),
        owner.to_owned(),
        id.to_owned(),
        path.to_owned(),
        depth,
    );
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(&ptr) = map.get(&key) {
        let cb = ptr as *mut RcSubmenuCallback;
        // SAFETY: cb is a leaked RcSubmenuCallback owned for process lifetime.
        unsafe {
            if (*cb).strong < (1usize << 30) {
                (*cb).strong = 1usize << 40;
            }
        }
        return ptr as *const RcSubmenuCallback;
    }
    let boxed = Box::new(RcSubmenuCallback {
        strong: 1usize << 40,
        weak: 1,
        action: SubmenuAction {
            target: target.to_owned(),
            owner: owner.to_owned(),
            id: id.to_owned(),
            path: path.to_owned(),
            depth,
        },
    });
    let ptr = Box::into_raw(boxed) as usize;
    map.insert(key, ptr);
    ptr as *const RcSubmenuCallback
}

const NATIVE_ID_ALIASES: &[(&str, &[&str])] = &[
    ("Add Friend", &["row-add-friend"]),
    ("Bookmark Message", &["bookmark"]),
    ("Change Nickname", &["change-identity", "row-friend-nickname"]),
    ("Copy Channel ID", &["copy-id"]),
    ("Copy Message ID", &["copy-id"]),
    ("Copy Message Link", &["copy-link"]),
    ("Copy User ID", &["devmode-copy-id-", "copy-id"]),
    ("Create Reminder", &["reminder"]),
    ("Create Thread", &["thread"]),
    ("Delete Message", &["delete"]),
    ("Edit Message", &["edit"]),
    ("End Poll Now", &["end-poll-early"]),
    ("Mark as Official", &["guild-official-set"]),
    ("Mark As Read", &["mark-channel-read"]),
    ("Mark Unread", &["mark-channel-unread"]),
    ("Mention", &["row-mention"]),
    ("Message", &["message-user"]),
    ("Pin Message", &["pin"]),
    ("Profile", &["user-profile"]),
    ("Remove Friend", &["row-remove-friend"]),
    ("Report Message", &["report"]),
    ("Resend message", &["resend"]),
    ("Speak Message", &["tts"]),
    ("Unmark as Official", &["guild-official-unset"]),
];

fn native_id_matches(label: &str, id: &str) -> bool {
    if let Some((_, aliases)) = NATIVE_ID_ALIASES
        .iter()
        .find(|(name, _)| label.trim().eq_ignore_ascii_case(name))
        && aliases.iter().any(|alias| id.eq_ignore_ascii_case(alias))
    {
        return true;
    }
    let mut id_chars = id.bytes();
    let mut separated = false;
    for b in label.trim().bytes() {
        if b.is_ascii_alphanumeric() {
            let Some(want) = id_chars.next() else { return false };
            if !want.eq_ignore_ascii_case(&b.to_ascii_lowercase()) {
                return false;
            }
            separated = false;
        } else if !separated {
            if id_chars.next() != Some(b'-') {
                return false;
            }
            separated = true;
        }
    }
    id_chars.next().is_none()
}

fn entry_text_matches(label: &str, id: Option<&str>, needle: &str) -> bool {
    label.eq_ignore_ascii_case(needle) || id.is_some_and(|id| native_id_matches(needle, id))
}

fn classify_menu(labels: &[String], ids: &[String]) -> Option<&'static str> {
    if labels.is_empty() && ids.is_empty() {
        return None;
    }
    let by_label = |needle: &str| labels.iter().any(|l| l.eq_ignore_ascii_case(needle));
    let has = |needle: &str| by_label(needle) || ids.iter().any(|id| native_id_matches(needle, id));
    let has_sub = |needle: &str| {
        let n = needle.to_ascii_lowercase();
        labels.iter().any(|l| l.to_ascii_lowercase().contains(&n))
    };

    if has("Copy Message Link")
        || has("Mark Unread")
        || has("Copy Text")
        || has("Pin Message")
        || has("Unpin Message")
        || has("Delete Message")
        || has("Edit Message")
        || has("Add Reaction")
        || (has("Reply") && has("Forward"))
        || by_label("Copy Message ID")
    {
        return Some("message");
    }
    if has("Copy Game ID")
        || has("Copy Activity ID")
        || has("Join Activity")
        || has("Launch Activity")
        || has("Leave Activity")
    {
        return Some("activity-context");
    }
    if has("Copy Attachment ID")
        || has("Copy Image")
        || has("Save Image")
        || has("Save Image As")
        || has("Save Image As...")
        || has("Copy Image Link")
        || has("Copy Image Address")
        || has("Open Image")
        || (has("Open Link") && has("Copy Link") && !has("Reply"))
    {
        return Some("image-context");
    }
    if has("Edit Role") || has("Delete Role") || has("View Server as Role") || has("Duplicate Role") {
        return Some("guild-settings-role-context");
    }
    if has("Copy Role ID") {
        return Some("dev-context");
    }
    if has("Copy Category ID")
        || has("Edit Category")
        || has("Delete Category")
        || has("Collapse Category")
        || has("Collapse All Categories")
    {
        return Some("channel-category-context");
    }
    if has("Leave Group") {
        return Some("gdm-context");
    }
    if has("Join Thread") || has("Leave Thread") || has("Edit Thread") || has("Delete Thread") {
        return Some("thread-context");
    }
    if by_label("Copy Channel ID")
        || has("Mute Channel")
        || has("Unmute Channel")
        || has("Edit Channel")
        || has("Delete Channel")
        || has("Duplicate Channel")
        || has("Close DM")
        || (has("Mark As Read")
            && (has("Notification Settings") || has("Invite People") || has("Create Invite"))
            && !has("Server Settings"))
    {
        return Some("channel-context");
    }
    if has("Folder Settings") || has("Mark Folder As Read") || has("Collapse Folder") || has("Delete Folder") {
        return Some("folder-context");
    }
    if has("Copy Server ID")
        || has("Server Settings")
        || has("Leave Server")
        || has("Mute Server")
        || has("Unmute Server")
        || has("Create Channel")
        || has("Create Category")
        || has("Hide Muted Channels")
        || has("Edit Server Profile")
    {
        return Some("guild-context");
    }
    if has("Watch Stream")
        || has("Stop Watching")
        || has("Stream Volume")
        || has("Mute Stream")
        || has("Stream Quality")
        || has("Hide Stream Preview")
    {
        return Some("stream-context");
    }
    if has("Switch Accounts")
        || has("Set Custom Status")
        || has("Edit Custom Status")
        || (has("Online") && has("Idle") && has("Do Not Disturb"))
    {
        return Some("account");
    }
    if by_label("Copy User ID")
        || has("Remove Friend")
        || has("Add Friend")
        || has("Change Nickname")
        || (has("Profile")
            && (has("Message") || has("Mention") || has("Block") || has("Ignore") || has("Call") || has("Roles")))
        || has_sub("Copy User ID")
    {
        return Some("user-context");
    }
    if has("Upload a File")
        || has("Create Poll")
        || has("Create Thread")
        || has("Send Voice Message")
        || has("Use Apps")
    {
        return Some("channel-attach");
    }
    if has("Copy Emoji ID")
        || has("Copy Emoji")
        || has("Open Emoji Image Link")
        || has("Copy Emoji Link")
        || has("Copy Sticker ID")
        || has("Copy Sticker Image Link")
        || has("Remove from Frequently Used")
    {
        return Some("expression-picker");
    }
    if has("Favorite GIF") || has("Unfavorite GIF") || has("Copy GIF Link") || has("Open GIF Link") {
        return Some("gif-picker");
    }
    if has("Accept Quest") || has("Claim Reward") || has("Copy Quest Link") || has("Hide Quest") {
        return Some("quests-entry");
    }
    if has("Favorite Sound")
        || has("Unfavorite Sound")
        || has("Play Sound")
        || has("Sound Volume")
        || has("Send Sound")
        || has("Copy Sound")
    {
        return Some("sound-button-context");
    }
    if has("Toggle Detection") || has("Remove Game") || has("Toggle Overlay") {
        return Some("registered-game-overflow-menu");
    }
    if has("Hide Member List") || has("Show Member List") || has("Collapsible UI") {
        return Some("vc-collapsible-ui-toolbar-menu");
    }
    if has("User Settings")
        || has("Log Out")
        || (has("Appearance") && has("Voice & Video"))
        || (has("My Account") && has("Profiles"))
    {
        return Some("user-settings-cog");
    }
    if has("Spellcheck")
        || has("Add to Dictionary")
        || has("Send Message Button")
        || (has("Paste") && (has("Cut") || has("Copy") || has("Select All")))
    {
        return Some("textarea-context");
    }
    None
}

/// The navIds of Equicord's web menus whose rows go into `menu_target`, besides its own.
fn nav_ids(menu_target: &str) -> &'static [&'static str] {
    match menu_target {
        "message" => &["", "message-actions"],
        "guild-context" => &["guild-header-popout"],
        "attachment-link-context" => &["image-context", "attachment-context"],
        "dev-context" => &["role-context"],
        "guild-settings-role-context" => &["role-context", "dev-context"],
        "activity-context" => &["activity-menu", "activity-context-menu"],
        _ => &[],
    }
}

fn target_matches_menu(menu_target: &str, entry_target: &str) -> bool {
    entry_target == menu_target || nav_ids(menu_target).contains(&entry_target)
}

fn entry_label(ext: &extensions::ExtensionEntry) -> &str {
    ext.meta["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&ext.id)
}

fn select_menu_entries(
    entries: Vec<extensions::ExtensionEntry>,
    target: &str,
    limit: usize,
) -> Vec<extensions::ExtensionEntry> {
    let mut seen_ids: HashSet<(String, String)> = HashSet::new();
    let mut seen_labels: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::new();
    for ext in entries {
        if ext.slot != "context_menu"
            || !target_matches_menu(target, ext.target.as_str())
            || ext.hidden
            || extensions::is_hidden(&ext.slot, &ext.owner, &ext.id)
        {
            continue;
        }
        let id_key = (ext.owner.clone(), ext.id.clone());
        let label_key = (ext.owner.clone(), entry_label(&ext).to_ascii_lowercase());
        if !seen_ids.insert(id_key) || !seen_labels.insert(label_key) {
            continue;
        }
        out.push(ext);
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// A row with a `render` function as its plugin answered for this opening, None when it is hidden.
fn answered(mut ext: extensions::ExtensionEntry, answers: &serde_json::Value) -> Option<extensions::ExtensionEntry> {
    if ext.meta["render"] != true {
        return Some(ext);
    }
    let patch = answers[&ext.owner][&ext.id].as_object()?;
    ext.meta.as_object_mut()?.extend(patch.clone());
    Some(ext)
}

/// Asks the plugins of rows with a `render` function once per opening of the menu and applies their answers.
fn rendered_entries(
    target: &str,
    ctx: &extensions::LiveUiContext,
    items: Vec<extensions::ExtensionEntry>,
    details: &MenuDetails,
) -> Vec<extensions::ExtensionEntry> {
    if !items.iter().any(|ext| ext.meta["render"] == true) {
        return items;
    }
    let key = [ctx.channel_id, ctx.guild_id, ctx.user_id, ctx.message_id];
    let now = Instant::now();
    let known = OPENINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get_mut(target)
        .filter(|opening| {
            opening.ctx == key && opening.details == *details && now.duration_since(opening.seen) < OPENING_GAP
        })
        .map(|opening| {
            opening.seen = now;
            opening.answers.clone()
        });
    let answers = known.unwrap_or_else(|| {
        let rows: Vec<_> = items
            .iter()
            .filter(|ext| ext.meta["render"] == true)
            .map(|ext| json!({ "owner": ext.owner, "target": ext.target, "id": ext.id }))
            .collect();
        let mut payload = json!({ "navId": target, "rows": rows, "answers": {} });
        for (name, id) in [
            ("channelId", ctx.channel_id),
            ("guildId", ctx.guild_id),
            ("userId", ctx.user_id),
            ("messageId", ctx.message_id),
        ] {
            if id != 0 {
                payload[name] = json!(id.to_string());
            }
        }
        details.add_to(&mut payload);
        let answers = match gateway::local(OPEN_EVENT, payload.to_string()) {
            Some(Verdict::Replace(next)) => serde_json::from_str::<serde_json::Value>(&next)
                .map(|mut next| next["answers"].take())
                .unwrap_or_default(),
            _ => serde_json::Value::Null,
        };
        OPENINGS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(
                target.to_owned(),
                Opening {
                    ctx: key,
                    details: details.clone(),
                    seen: now,
                    answers: answers.clone(),
                },
            );
        answers
    });
    items.into_iter().filter_map(|ext| answered(ext, &answers)).collect()
}

unsafe fn read_shared_string(at: *const u8) -> Option<String> {
    let bytes = unsafe { SharedString::bytes_at(at, MAX_LABEL_BYTES) }.ok()?;
    if bytes.is_empty() {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

unsafe fn read_slice_texts(ptr: *const u8, len: usize) -> (Vec<String>, Vec<String>) {
    if ptr.is_null() || len == 0 || len > 128 {
        return (Vec::new(), Vec::new());
    }
    let mut labels = Vec::with_capacity(len.min(64));
    let mut ids = Vec::with_capacity(len.min(64));
    for i in 0..len.min(64) {
        let entry = unsafe { ptr.add(i * ENTRY_STRIDE.load(Ordering::Relaxed)) };
        let disc = unsafe { entry.cast::<u64>().read_unaligned() };
        let item_offset = match disc {
            2 => Some(ITEM_OFFSET),
            0 | 1 | 3 => Some(SUBMENU_ITEM_OFFSET),
            _ => None,
        };
        let Some(off) = item_offset else { continue };
        let label_ptr = unsafe { entry.add(off + ITEM_LABEL_OFFSET) };
        if let Some(label) = unsafe { read_shared_string(label_ptr) } {
            labels.push(label);
        }
        let id_ptr = unsafe { entry.add(off + ITEM_ID_OFFSET) };
        if let Some(id) = unsafe { read_shared_string(id_ptr) } {
            ids.push(id);
        }
    }
    (labels, ids)
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_menu_from_entries_entry}",
    ".p2align 2",
    "{eq_menu_from_entries_entry}:",
    "    stp x29, x30, [sp, #-48]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    str x8, [sp, #32]",
    "    bl {eq_transform_menu_vec}",
    "    ldr x8, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #48",
    crate::utils::arm64::load_trampoline!("{menu_tramp}"),
    "    br x16",
    ".globl {eq_menu_extend_entry}",
    ".p2align 2",
    "{eq_menu_extend_entry}:",
    "    mov x2, x30",
    "    b {eq_menu_extend}",
    ".globl {eq_textarea_menu_entry}",
    ".p2align 2",
    "{eq_textarea_menu_entry}:",
    "    stp x29, x30, [sp, #-48]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    str x8, [sp, #32]",
    "    bl {eq_transform_menu_vec}",
    "    ldr x8, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #48",
    crate::utils::arm64::load_trampoline!("{textarea_menu}"),
    "    br x16",
    ".globl {eq_call_menu_item_new}",
    ".p2align 2",
    "{eq_call_menu_item_new}:",
    "    mov x9, x0",
    "    mov x0, x1",
    "    mov w1, w2",
    "    mov w2, w3",
    "    mov x8, x4",
    "    br x9",
    ".globl {eq_call_header_row_new}",
    ".p2align 2",
    "{eq_call_header_row_new}:",
    "    mov x9, x0",
    "    mov x8, x1",
    "    mov x0, x2",
    "    mov x1, x3",
    "    mov x2, x4",
    "    br x9",
    ".globl {eq_guild_header_rows_entry}",
    ".p2align 2",
    "{eq_guild_header_rows_entry}:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    ldr x9, [x0, #24]",
    "    ldr x9, [x9]",
    "    stp x8, x9, [sp, #16]",
    crate::utils::arm64::load_trampoline!("{rows_tramp}"),
    "    blr x16",
    "    ldp x0, x1, [sp, #16]",
    "    bl {rows_post}",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    ".globl {eq_submenu_call_entry}",
    ".p2align 2",
    "{eq_submenu_call_entry}:",
    "    mov x1, x8",
    "    b {eq_submenu_call_detour}",
    ".globl {eq_chat_msg_menu_entry}",
    ".p2align 2",
    "{eq_chat_msg_menu_entry}:",
    "    stp x29, x30, [sp, #-128]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    str q0, [sp, #96]",
    "    bl {rec_chat_msg}",
    "    ldr q0, [sp, #96]",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #128",
    crate::utils::arm64::load_trampoline!("{chat_msg_tramp}"),
    "    br x16",
    menu_tramp = sym MENU_TRAMP,
    textarea_menu = sym TEXTAREA_MENU,
    rec_chat_msg = sym record_chat_message_menu_ids,
    chat_msg_tramp = sym CHAT_MSG_MENU_TRAMP,
    rows_tramp = sym HEADER_ROWS_TRAMP,
    rows_post = sym guild_header_rows,
    eq_menu_from_entries_entry = sym eq_menu_from_entries_entry,
    eq_transform_menu_vec = sym eq_transform_menu_vec,
    eq_menu_extend_entry = sym eq_menu_extend_entry,
    eq_menu_extend = sym eq_menu_extend,
    eq_textarea_menu_entry = sym eq_textarea_menu_entry,
    eq_call_menu_item_new = sym eq_call_menu_item_new,
    eq_call_header_row_new = sym eq_call_header_row_new,
    eq_guild_header_rows_entry = sym eq_guild_header_rows_entry,
    eq_submenu_call_entry = sym eq_submenu_call_entry,
    eq_submenu_call_detour = sym eq_submenu_call_detour,
    eq_chat_msg_menu_entry = sym eq_chat_msg_menu_entry,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_menu_from_entries_entry();
    fn eq_menu_extend_entry();
    fn eq_textarea_menu_entry();
    fn eq_call_menu_item_new(fn_ptr: usize, label: *const SharedString, kind: u8, checked: u8, out: *mut u8);
    fn eq_call_header_row_new(fn_ptr: usize, row: *mut u8, id: *const u8, len: usize, label: *const SharedString);
    fn eq_guild_header_rows_entry();
    fn eq_submenu_call_entry();
    fn eq_chat_msg_menu_entry();
}

unsafe fn push_entry(vec: *mut RawVecMenuEntry, entry: &MenuEntry) {
    let v = unsafe { &mut *vec };
    if v.len == v.cap {
        let grow: extern "C" fn(*mut RawVecMenuEntry) =
            unsafe { core::mem::transmute(GROW_ONE.load(Ordering::Relaxed)) };
        grow(vec);
    }
    if v.ptr.is_null() || v.len >= v.cap {
        return;
    }
    let stride = ENTRY_STRIDE.load(Ordering::Relaxed);
    let dst = unsafe { v.ptr.add(v.len * stride) };
    unsafe { core::ptr::copy_nonoverlapping(entry.0.as_ptr(), dst, stride) };
    v.len += 1;
}

fn entry_matches_context(
    meta: &serde_json::Value,
    ctx: &extensions::LiveUiContext,
    msg_ov: Option<&crate::api::state::MessageRowOverride>,
) -> bool {
    let Some(req) = meta["requires"].as_str() else {
        return true;
    };
    match req {
        "guild" => ctx.guild_id != 0,
        "channel" => ctx.channel_id != 0,
        "user" => ctx.user_id != 0,
        "message" => ctx.message_id != 0,
        "message-deleted" => msg_ov.is_some_and(|ov| ov.deleted),
        "message-history" => msg_ov.is_some_and(|ov| ov.has_history || ov.deleted || !ov.edit_lines.is_empty()),
        "message-edits" => msg_ov.is_some_and(|ov| !ov.edit_lines.is_empty()),
        "message-diff" => msg_ov.is_some_and(|ov| (ov.has_history || !ov.edit_lines.is_empty()) && ov.show_edit_diffs),
        _ => true,
    }
}

unsafe fn build_menu_item(item_new: usize, label: &str, meta: &serde_json::Value, item_buf: *mut u8) {
    // MenuItem::new(&label, kind, checked) where kind: 0 = plain action, 1 = checkbox, 2 = radio.
    let (kind, checked): (u8, u8) = if let Some(b) = meta["checked"].as_bool() {
        let k = if meta["radio"].as_bool() == Some(true) { 2 } else { 1 };
        (k, u8::from(b))
    } else {
        (0, 0)
    };
    let shared = gpui::menu_label::label(label, meta);
    // SAFETY: item_new initializes a MenuItem of `ENTRY_STRIDE - SUBMENU_ITEM_OFFSET` bytes at `item_buf`.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        eq_call_menu_item_new(item_new, &shared, kind, checked, item_buf)
    };
    // SAFETY: item_new is `MenuItem::new(sret, &label, kind, checked)`.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let item_new: extern "C" fn(*mut u8, *const SharedString, u8, u8) = core::mem::transmute(item_new);
        item_new(item_buf, &shared, kind, checked);
    }
    let icon = if meta["nativeIcon"].as_str() == Some("history") {
        Some(HARVESTED_CLOCK_ICON.load(Ordering::Relaxed)).filter(|&id| id != 0xffff)
    } else {
        icon_id(meta)
    };
    if let Some(id) = icon {
        // SAFETY: `item_buf` points to an initialized MenuItem whose leading icon is `None`.
        unsafe {
            item_buf.cast::<u64>().write_unaligned(ITEM_ICON_NAME_TAG);
            item_buf.add(ITEM_LEADING_ICON_OFFSET).cast::<u16>().write_unaligned(id);
        }
    }
    // Apply Phoenix's exact harvested Danger (red) flag byte (never hardcode an unverified enum offset).
    if meta["danger"].as_bool() == Some(true) || meta["color"].as_str() == Some("danger") {
        let encoded = HARVESTED_DANGER_BYTE.load(Ordering::Relaxed);
        if encoded != 0 {
            let off = encoded >> 8;
            let val = (encoded & 0xff) as u8;
            let item_size = ENTRY_STRIDE.load(Ordering::Relaxed) - SUBMENU_ITEM_OFFSET;
            if (item_size - 0x10..item_size).contains(&off) {
                // SAFETY: `item_buf` points to an initialized MenuItem of `item_size` bytes and `(off, val)`
                // was harvested directly from a live native Danger item (e.g. Report/Delete Message).
                unsafe { item_buf.add(off).write(val) };
            }
        }
    }
}

fn icon_id(meta: &serde_json::Value) -> Option<u16> {
    let path = meta["icon"].as_str()?;
    gpui::ICONS
        .get()?
        .iter()
        .find(|(name, _)| name == path)
        .map(|&(_, id)| id)
}

fn action_value(meta: &serde_json::Value) -> Option<String> {
    match &meta["value"] {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

unsafe fn build_action_entry(
    item_new: usize,
    cb_target: &str,
    owner: &str,
    id: &str,
    label: &str,
    meta: &serde_json::Value,
) -> MenuEntry {
    let cb_ptr = callback_for(cb_target, owner, id, label, action_value(meta).as_deref());
    let mut entry = MenuEntry([0u8; ENTRY_LIMIT]);
    entry.0[0..8].copy_from_slice(&2u64.to_le_bytes()); // MenuEntry::Action
    entry.0[8..16].copy_from_slice(&0u64.to_le_bytes()); // Rc callback variant
    entry.0[16..24].copy_from_slice(&(cb_ptr as usize as u64).to_le_bytes());
    entry.0[24..32]
        .copy_from_slice(&(&MENU_CALLBACK_VTABLE as *const MenuCallbackVtable as usize as u64).to_le_bytes());
    let item_buf = entry.0[ITEM_OFFSET..].as_mut_ptr();
    // SAFETY: `item_buf` is aligned inside `MenuEntry`, which holds the `ENTRY_STRIDE` bytes the item needs.
    unsafe { build_menu_item(item_new, label, meta, item_buf) };
    entry
}

#[allow(clippy::too_many_arguments)]
unsafe fn build_submenu_entry(
    item_new: usize,
    cb_target: &str,
    owner: &str,
    id: &str,
    path: &str,
    depth: u8,
    label: &str,
    meta: &serde_json::Value,
) -> MenuEntry {
    let sub_ptr = submenu_callback_for(cb_target, owner, id, path, depth);
    let mut entry = MenuEntry([0u8; ENTRY_LIMIT]);
    entry.0[0..8].copy_from_slice(&1u64.to_le_bytes()); // MenuEntry::Submenu (disc=1: App-only Fn(&mut App) -> Vec<MenuEntry>; disc=0 re-enters Workspace::update!)
    entry.0[8..16].copy_from_slice(&(sub_ptr as usize as u64).to_le_bytes());
    entry.0[16..24]
        .copy_from_slice(&(&SUBMENU_CALLBACK_VTABLE as *const MenuCallbackVtable as usize as u64).to_le_bytes());
    entry.0[24..32].copy_from_slice(&2u64.to_le_bytes()); // Option<ActionCallback>::None
    let item_buf = entry.0[SUBMENU_ITEM_OFFSET..].as_mut_ptr();
    // SAFETY: `item_buf` is aligned inside `MenuEntry` at +0x30, and the item ends at `ENTRY_STRIDE`.
    unsafe { build_menu_item(item_new, label, meta, item_buf) };
    entry
}

fn separator_entry() -> MenuEntry {
    let mut sep = MenuEntry([0u8; ENTRY_LIMIT]);
    sep.0[0..8].copy_from_slice(&4u64.to_le_bytes());
    sep
}

#[cfg_attr(target_arch = "aarch64", unsafe(no_mangle))]
extern "C" fn eq_submenu_call_detour(action: *const SubmenuAction, out: *mut RawVecMenuEntry) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is Phoenix's sret buffer for `Vec<MenuEntry>`.
    unsafe {
        (*out).cap = 0;
        (*out).ptr = core::ptr::NonNull::<MenuEntry>::dangling().as_ptr().cast();
        (*out).len = 0;
    }
    let item_new = MENU_ITEM_NEW.load(Ordering::Relaxed);
    if action.is_null() || item_new == 0 || GROW_ONE.load(Ordering::Relaxed) == 0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `action` points inside a leaked `RcSubmenuCallback`.
        let act = unsafe { &*action };
        submenu_rows(act, |row| {
            // SAFETY: `item_new` is `MenuItem::new` and `out` is the sret `Vec<MenuEntry>` set up above.
            let entry = match row {
                None => separator_entry(),
                Some(SubmenuRow {
                    label,
                    meta,
                    path: Some(path),
                    ..
                }) => unsafe {
                    build_submenu_entry(
                        item_new,
                        &act.target,
                        &act.owner,
                        &act.id,
                        &path,
                        act.depth + 1,
                        label,
                        meta,
                    )
                },
                Some(SubmenuRow {
                    id,
                    label,
                    meta,
                    path: None,
                }) => unsafe { build_action_entry(item_new, &act.target, &act.owner, id, label, meta) },
            };
            unsafe { push_entry(out, &entry) };
        });
    }));
}

struct SubmenuRow<'a> {
    id: &'a str,
    label: &'a str,
    meta: &'a serde_json::Value,
    path: Option<String>,
}

fn submenu_rows(act: &SubmenuAction, mut push: impl FnMut(Option<SubmenuRow>)) {
    let (ctx, _) = snapshotted_menu_context();
    let msg_ov = crate::api::state::message_override(ctx.message_id);
    let meta = match extensions::all_entries().into_iter().find(|e| {
        e.slot == "context_menu"
            && e.owner == act.owner
            && e.id == act.id
            && (e.target == act.target || e.target.is_empty())
    }) {
        Some(ext) => {
            let answers = if ext.meta["render"] == true {
                OPENINGS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .and_then(|openings| openings.values().max_by_key(|opening| opening.seen))
                    .map(|opening| opening.answers.clone())
                    .unwrap_or_default()
            } else {
                serde_json::Value::Null
            };
            let Some(ext) = answered(ext, &answers) else {
                return;
            };
            ext.meta
        }
        None => {
            let openings = PATCH_OPENINGS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(row) = openings
                .as_ref()
                .and_then(|openings| openings.get(&act.target))
                .and_then(|opening| opening.answers["children"].as_array())
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_array)
                .flatten()
                .find(|row| row["owner"] == act.owner.as_str() && row["id"] == act.id.as_str())
                .cloned()
            else {
                return;
            };
            row
        }
    };
    let mut current_children = meta["children"].as_array();
    if !act.path.is_empty() {
        for seg in act.path.split('\x1f') {
            let Some(arr) = current_children else {
                return;
            };
            let matched = arr.iter().find(|ch| {
                let cid = ch["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| ch["label"].as_str().map(str::trim));
                cid == Some(seg)
            });
            current_children = matched.and_then(|ch| ch["children"].as_array());
        }
    }
    let Some(children) = current_children else {
        return;
    };
    let mut pending_sep = false;
    let mut pushed_any = false;
    for child in children {
        if child["type"].as_str() == Some("separator") || child["separator"].as_bool() == Some(true) {
            if pushed_any {
                pending_sep = true;
            }
            continue;
        }
        if !entry_matches_context(child, &ctx, msg_ov.as_ref()) {
            continue;
        }
        let Some(label) = child["label"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let child_id = child["id"].as_str().filter(|s| !s.is_empty()).unwrap_or(label);
        if pending_sep {
            push(None);
            pending_sep = false;
        }
        let has_nested = child["children"].as_array().is_some_and(|c| !c.is_empty());
        let path = (has_nested && act.depth < MAX_SUBMENU_DEPTH).then(|| {
            if act.path.is_empty() {
                child_id.to_owned()
            } else {
                format!("{}\x1f{child_id}", act.path)
            }
        });
        push(Some(SubmenuRow {
            id: child_id,
            label,
            meta: child,
            path,
        }));
        pushed_any = true;
    }
}

fn find_entry_index_by_labels(entries: &[MenuEntry], needles: &[&str], last: bool) -> Option<usize> {
    let mut found = None;
    for (i, entry) in entries.iter().enumerate() {
        let ptr = entry.0.as_ptr();
        let disc = unsafe { ptr.cast::<u64>().read_unaligned() };
        let item_offset = match disc {
            2 => Some(ITEM_OFFSET),
            0 | 1 | 3 => Some(SUBMENU_ITEM_OFFSET),
            _ => None,
        };
        let Some(off) = item_offset else { continue };
        let Some(label) = (unsafe { read_shared_string(ptr.add(off + ITEM_LABEL_OFFSET)) }) else {
            continue;
        };
        let id = unsafe { read_shared_string(ptr.add(off + ITEM_ID_OFFSET)) };
        if needles.iter().any(|n| entry_text_matches(&label, id.as_deref(), n)) {
            if !last {
                return Some(i);
            }
            found = Some(i);
        }
    }
    found
}

fn anchor_labels(val: &serde_json::Value) -> Vec<&str> {
    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return vec![s];
    }
    val.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .collect()
        })
        .unwrap_or_default()
}

// Exact native buttons removed by Original Equicord's MessageLogger on deleted messages
// (`buttonsToRemove` + first reaction section + Phoenix-only Share Link).
const DELETED_MSG_BUTTONS_TO_REMOVE: &[&str] = &[
    "Add Reaction",
    "Edit Message",
    "Reply",
    "Forward",
    "Create Thread",
    "Pin Message",
    "Unpin Message",
    "Delete Message",
    "Mark Unread",
    "Apps",
    "Bookmark Message",
    "Create Reminder",
    "Share Link",
];

fn harvest_native_styles(entries: &[MenuEntry]) {
    let need_clock = HARVESTED_CLOCK_ICON.load(Ordering::Relaxed) == 0xffff;
    let need_danger = HARVESTED_DANGER_BYTE.load(Ordering::Relaxed) == 0;
    if !need_clock && !need_danger {
        return;
    }
    let tail_at = ENTRY_STRIDE.load(Ordering::Relaxed) - SUBMENU_ITEM_OFFSET - 0x10;
    let mut normal_tail: Option<[u8; 16]> = None;
    let mut danger_tail: Option<[u8; 16]> = None;
    for entry in entries {
        let ptr = entry.0.as_ptr();
        let disc = unsafe { ptr.cast::<u64>().read_unaligned() };
        let off = match disc {
            2 => Some(ITEM_OFFSET),
            0 | 1 | 3 => Some(SUBMENU_ITEM_OFFSET),
            _ => None,
        };
        let Some(off) = off else { continue };
        let Some(label) = (unsafe { read_shared_string(ptr.add(off + ITEM_LABEL_OFFSET)) }) else {
            continue;
        };
        let id = unsafe { read_shared_string(ptr.add(off + ITEM_ID_OFFSET)) };
        let matches = |needle: &str| entry_text_matches(&label, id.as_deref(), needle);
        if need_clock
            && matches("Create Reminder")
            && unsafe { ptr.add(off).cast::<u64>().read_unaligned() } == ITEM_ICON_NAME_TAG
        {
            let icon = unsafe { ptr.add(off + ITEM_LEADING_ICON_OFFSET).cast::<u16>().read_unaligned() };
            if icon != 0xffff {
                HARVESTED_CLOCK_ICON.store(icon, Ordering::Relaxed);
            }
        }
        if need_danger && disc == 2 {
            let mut tail = [0u8; 16];
            tail.copy_from_slice(&entry.0[off + tail_at..off + tail_at + 0x10]);
            if normal_tail.is_none()
                && (matches("Copy Text")
                    || matches("Copy Message Link")
                    || matches("Copy Message ID")
                    || matches("Mark As Read")
                    || matches("Server Settings")
                    || matches("Profile"))
            {
                normal_tail = Some(tail);
            } else if danger_tail.is_none()
                && (matches("Report Message")
                    || matches("Delete Message")
                    || matches("Leave Server")
                    || matches("Delete Channel")
                    || matches("Remove Friend")
                    || matches("Block"))
            {
                danger_tail = Some(tail);
            }
        }
    }
    if need_danger && let (Some(norm), Some(dang)) = (normal_tail, danger_tail) {
        // Scan candidate variant/color bytes inside `+0x1d3..+0x1e0` starting with `+0x1de`
        // (`Option<MenuItemVariant>`, initialized to `0xff` in `MenuItem::new` and defaulted
        // to `2` in `0x1066186f8`).
        for rel in [0x0eusize, 0x0d, 0x04, 0x03, 0x06, 0x07, 0x08, 0x0c, 0x0f] {
            if dang[rel] != norm[rel] {
                let abs_off = tail_at + rel;
                HARVESTED_DANGER_BYTE.store((abs_off << 8) | usize::from(dang[rel]), Ordering::Relaxed);
                break;
            }
        }
    }
}

/// Remove entries matching `remove_labels` (and optionally `disc == 5` custom header bars such as
/// the 4 quick-reaction emoji buttons) from our borrowed slice copy, then collapse leading,
/// trailing, and duplicate consecutive separators (`disc == 4`).
fn strip_menu_entries(entries: &mut Vec<MenuEntry>, remove_labels: &[&str], strip_custom: bool) {
    let mut filtered: Vec<(MenuEntry, bool)> = Vec::with_capacity(entries.len());
    for entry in entries.drain(..) {
        let ptr = entry.0.as_ptr();
        let disc = unsafe { ptr.cast::<u64>().read_unaligned() };
        if strip_custom && disc == 5 {
            continue;
        }
        let off = match disc {
            2 => Some(ITEM_OFFSET),
            0 | 1 | 3 => Some(SUBMENU_ITEM_OFFSET),
            _ => None,
        };
        if let Some(off) = off
            && let Some(label) = unsafe { read_shared_string(ptr.add(off + ITEM_LABEL_OFFSET)) }
            && remove_labels.iter().any(|r| {
                let id = unsafe { read_shared_string(ptr.add(off + ITEM_ID_OFFSET)) };
                entry_text_matches(&label, id.as_deref(), r)
            })
        {
            continue;
        }
        filtered.push((entry, disc == 4));
    }
    let mut prev_sep = true;
    for (entry, is_sep) in filtered {
        if is_sep {
            if prev_sep {
                continue;
            }
            prev_sep = true;
            entries.push(entry);
        } else {
            prev_sep = false;
            entries.push(entry);
        }
    }
    while let Some(last) = entries.last() {
        let disc = unsafe { last.0.as_ptr().cast::<u64>().read_unaligned() };
        if disc == 4 {
            entries.pop();
        } else {
            break;
        }
    }
}

/// Universal menu transformer invoked once per popup menu before `Menu::from_entries` or
/// `Vec<MenuEntry>::extend`. Returns `Some((target, transformed))` when the menu was modified,
/// or `None` to leave the original `Vec<MenuEntry>` untouched.
fn transform_menu_slice(entries_ptr: *const u8, entries_len: usize) -> Option<(&'static str, Vec<MenuEntry>)> {
    let item_new = MENU_ITEM_NEW.load(Ordering::Relaxed);
    if entries_ptr.is_null() || entries_len == 0 || entries_len > 128 || item_new == 0 {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // Double-injection guard: check whether this `Vec<MenuEntry>` already contains any
        // Equicord-built action or submenu callback vtable, and whether any `disc == 5` custom
        // header bar (e.g. quick-reactions bar prepended in `A` before `extend`) is present.
        let action_vt = &MENU_CALLBACK_VTABLE as *const MenuCallbackVtable as usize as u64;
        let submenu_vt = &SUBMENU_CALLBACK_VTABLE as *const MenuCallbackVtable as usize as u64;
        let mut already_injected = false;
        let mut has_custom_header = false;
        let stride = ENTRY_STRIDE.load(Ordering::Relaxed);
        for i in 0..entries_len {
            // SAFETY: `i < entries_len` and each `MenuEntry` is `stride` bytes.
            let entry = unsafe { entries_ptr.add(i * stride) };
            let disc = unsafe { entry.cast::<u64>().read_unaligned() };
            if disc == 5 {
                has_custom_header = true;
            }
            if (disc == 2 && unsafe { entry.add(24).cast::<u64>().read_unaligned() } == action_vt)
                || (disc == 1 && unsafe { entry.add(16).cast::<u64>().read_unaligned() } == submenu_vt)
            {
                already_injected = true;
            }
        }
        // SAFETY: `(entries_ptr, entries_len)` is Phoenix's live `&[MenuEntry]`.
        let (labels, ids) = unsafe { read_slice_texts(entries_ptr, entries_len) };
        let mut target = classify_menu(&labels, &ids).or_else(|| learned_menu(&labels))?;
        let mut ctx = extensions::live_context();
        if target == "message"
            && ctx.message_id != 0
            && CHAT_MSG_AUTHOR_FOR_MSG.load(Ordering::Acquire) == ctx.message_id
        {
            ctx.user_id = CHAT_MSG_AUTHOR.load(Ordering::Acquire);
        }
        if target == "channel-context" && ctx.channel_id != 0 {
            target = if LAST_GDM_CHANNEL_ID.load(Ordering::Acquire) == ctx.channel_id {
                "gdm-context"
            } else {
                match crate::api::state::query("channel", &ctx.channel_id.to_string(), "")["type"].as_u64() {
                    Some(3) => "gdm-context",
                    Some(4) => "channel-category-context",
                    Some(10..=12) => "thread-context",
                    _ => target,
                }
            };
        }
        let msg_ov = if target == "message" {
            crate::api::state::message_override(ctx.message_id)
        } else {
            None
        };
        let is_deleted_message = target == "message" && msg_ov.as_ref().is_some_and(|ov| ov.deleted);

        if already_injected {
            // Even after `extend` already injected items into `B`, strip any `disc == 5`
            // quick-reactions bar still living at the front of `A` on deleted messages.
            if is_deleted_message && has_custom_header {
                let mut buf: Vec<MenuEntry> = Vec::with_capacity(entries_len);
                for i in 0..entries_len {
                    let mut raw = MenuEntry([0u8; ENTRY_LIMIT]);
                    unsafe {
                        core::ptr::copy_nonoverlapping(entries_ptr.add(i * stride), raw.0.as_mut_ptr(), stride);
                    }
                    buf.push(raw);
                }
                strip_menu_entries(&mut buf, &[], true);
                return Some((target, buf));
            }
            return None;
        }

        let mut buf: Vec<MenuEntry> = Vec::with_capacity(entries_len + 8);
        for i in 0..entries_len {
            let mut raw = MenuEntry([0u8; ENTRY_LIMIT]);
            // SAFETY: `i < entries_len` and each `MenuEntry` is `stride` bytes; `MenuEntry`
            // has no Rust `Drop` so Phoenix's caller retains sole ownership of the original `Vec`.
            unsafe {
                core::ptr::copy_nonoverlapping(entries_ptr.add(i * stride), raw.0.as_mut_ptr(), stride);
            }
            buf.push(raw);
        }
        harvest_native_styles(&buf);

        if is_deleted_message {
            strip_menu_entries(&mut buf, DELETED_MSG_BUTTONS_TO_REMOVE, true);
        }
        let details = MenuDetails {
            selection: take_selection(target, &ctx, &buf),
            subject: menu_subject(target, &buf, ROLE_CALLBACKS.get().map_or(&[], Vec::as_slice)),
        };
        if target == "image-context" && matches!(details.subject, Some(("attachmentId", _))) {
            target = "attachment-link-context";
        }
        let items: Vec<_> = select_menu_entries(extensions::all_entries(), target, MAX_INJECTED_ITEMS)
            .into_iter()
            .filter(|ext| entry_matches_context(&ext.meta, &ctx, msg_ov.as_ref()))
            .collect();
        *LAST_MENU_CONTEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some((ctx, details.clone()));
        let items = rendered_entries(target, &ctx, items, &details);
        // The server list menu already got these as leyline rows.
        #[cfg(target_arch = "x86_64")]
        let items: Vec<_> = items
            .into_iter()
            .filter(|ext| {
                target != "guild-context" || LEYLINE.get().is_none() || !labels.iter().any(|l| l == entry_label(ext))
            })
            .collect();
        let added = !items.is_empty();
        let mut trailing = Vec::new();
        for ext in items {
            let dynamic_label = if msg_ov.as_ref().is_some_and(|ov| ov.diff_disabled) {
                ext.meta["labelWhenDiffDisabled"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            let label = dynamic_label.unwrap_or_else(|| entry_label(&ext));
            let cb_target = if ext.target.is_empty() { target } else { &ext.target };
            let is_submenu = ext.meta["children"].as_array().is_some_and(|c| !c.is_empty());
            let entry = if is_submenu {
                unsafe { build_submenu_entry(item_new, cb_target, &ext.owner, &ext.id, "", 0, label, &ext.meta) }
            } else {
                unsafe { build_action_entry(item_new, cb_target, &ext.owner, &ext.id, label, &ext.meta) }
            };

            let after = anchor_labels(&ext.meta["after"]);
            let before = anchor_labels(&ext.meta["before"]);
            if !after.is_empty()
                && let Some(pos) = find_entry_index_by_labels(&buf, &after, true)
            {
                buf.insert(pos + 1, entry);
                continue;
            }
            if !before.is_empty()
                && let Some(pos) = find_entry_index_by_labels(&buf, &before, false)
            {
                buf.insert(pos, entry);
                continue;
            }
            trailing.push((ext.meta["separatorBefore"].as_bool() == Some(true), entry));
        }
        if !trailing.is_empty() {
            if !buf.is_empty() {
                buf.push(separator_entry());
            }
            for (i, (sep_before, entry)) in trailing.into_iter().enumerate() {
                if i > 0 && sep_before {
                    buf.push(separator_entry());
                }
                buf.push(entry);
            }
        }
        let patched = patch_menu(target, &mut buf, &ctx) | js_patch_menu(target, &mut buf, &ctx, &details);
        (added || patched || is_deleted_message).then_some((target, buf))
    }))
    .ok()
    .flatten()
}

fn transform_menu_vec_inner(vec: *mut RawVecMenuEntry) -> Option<&'static str> {
    let grow_addr = GROW_ONE.load(Ordering::Relaxed);
    if vec.is_null() || grow_addr == 0 {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `vec` is Phoenix's live `&mut Vec<MenuEntry>` passed to `Menu::from_entries`
        // or `Vec<MenuEntry>::extend`.
        let v = unsafe { &mut *vec };
        let (target, transformed) = transform_menu_slice(v.ptr, v.len)?;
        let needed = transformed.len();
        if needed > v.cap {
            // SAFETY: `GROW_ONE` is Phoenix's `RawVec<MenuEntry>::grow_one(&mut self)` (reads `cap` at `[x0]`).
            let grow: extern "C" fn(*mut RawVecMenuEntry) = unsafe { core::mem::transmute(grow_addr) };
            for _ in 0..8 {
                if v.cap >= needed {
                    break;
                }
                let prev_cap = v.cap;
                grow(vec);
                if v.cap <= prev_cap {
                    return None;
                }
            }
        }
        if v.ptr.is_null() || v.cap < needed {
            return None;
        }
        // SAFETY: `v.ptr` has capacity for at least `needed` `MenuEntry` elements allocated by Phoenix;
        // `MenuEntry` is `Copy` so Phoenix's `Vec` retains sole ownership of every kept native entry.
        let stride = ENTRY_STRIDE.load(Ordering::Relaxed);
        for (i, entry) in transformed.iter().enumerate() {
            unsafe { core::ptr::copy_nonoverlapping(entry.0.as_ptr(), v.ptr.add(i * stride), stride) };
        }
        v.len = needed;
        Some(target)
    }))
    .ok()
    .flatten()
}

fn strip_custom_header_from_vec(vec: *mut RawVecMenuEntry) {
    if vec.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let v = unsafe { &mut *vec };
        if v.ptr.is_null() || v.len == 0 || v.len > 128 {
            return;
        }
        let stride = ENTRY_STRIDE.load(Ordering::Relaxed);
        let mut has_custom = false;
        for i in 0..v.len {
            let disc = unsafe { v.ptr.add(i * stride).cast::<u64>().read_unaligned() };
            if disc == 5 {
                has_custom = true;
                break;
            }
        }
        if !has_custom {
            return;
        }
        let mut buf: Vec<MenuEntry> = Vec::with_capacity(v.len);
        for i in 0..v.len {
            let mut raw = MenuEntry([0u8; ENTRY_LIMIT]);
            unsafe {
                core::ptr::copy_nonoverlapping(v.ptr.add(i * stride), raw.0.as_mut_ptr(), stride);
            }
            buf.push(raw);
        }
        strip_menu_entries(&mut buf, &[], true);
        if buf.len() <= v.cap {
            for (i, entry) in buf.iter().enumerate() {
                unsafe { core::ptr::copy_nonoverlapping(entry.0.as_ptr(), v.ptr.add(i * stride), stride) };
            }
            v.len = buf.len();
        }
    }));
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_transform_menu_vec(vec: *mut RawVecMenuEntry) {
    let _ = transform_menu_vec_inner(vec);
}

extern "C" fn eq_transform_menu_extend(dst: *mut RawVecMenuEntry, src: *mut RawVecMenuEntry) {
    let target = transform_menu_vec_inner(src);
    if target == Some("message") {
        let (ctx, _) = snapshotted_menu_context();
        if crate::api::state::message_override(ctx.message_id).is_some_and(|ov| ov.deleted) {
            strip_custom_header_from_vec(dst);
        }
    }
}

unsafe fn read_string(field: *const usize, limit: usize) -> Option<String> {
    // SAFETY: the capacity precedes the pointer. An absent String leaves its pointer and length uninitialized.
    let cap = unsafe { *field.sub(1) };
    if cap > isize::MAX as usize {
        return None;
    }
    // SAFETY: the caller holds the String until the menu builder returns.
    let [ptr, len] = unsafe { field.cast::<[usize; 2]>().read() };
    if !(1..=limit).contains(&len) || len > cap || !crate::utils::sys::is_plausible_ptr(ptr) {
        return None;
    }
    // SAFETY: the live String owns at least len bytes until the builder returns.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

fn menu_subject(target: &str, entries: &[MenuEntry], role_callbacks: &[usize]) -> Option<(&'static str, u64)> {
    let target = match target {
        "guild-settings-role-context" => "dev-context",
        "registered-game-overflow-menu" => "activity-context",
        _ => target,
    };
    let typed = match target {
        "expression-picker" => &[("emoji", "emojiId"), ("sticker", "stickerId")][..],
        "image-context" | "message" => &[
            ("attachment", "attachmentId"),
            ("attachment-link-context", "attachmentId"),
        ][..],
        "dev-context" => &[("role", "roleId")][..],
        "activity-context" => &[
            ("activity", "activityId"),
            ("application", "applicationId"),
            ("game", "activityId"),
            ("activity-card-menu", "activityId"),
            ("activity-play-menu", "activityId"),
            ("activity-menu", "activityId"),
        ][..],
        _ => return None,
    };
    let mut subject = None;
    for &entry in entries {
        let child = MenuChild::read(entry);
        let row_id = child.id.as_deref().unwrap_or_default();
        let typed_id = typed.iter().find_map(|&(kind, field)| {
            let (prefix, id) = row_id.rsplit_once('-')?;
            ((prefix == kind || prefix.rsplit('-').next()? == kind) && id.bytes().all(|b| b.is_ascii_digit()))
                .then(|| (field, id.to_owned()))
        });
        let (field, raw) = if let Some(pair) = typed_id {
            pair
        } else {
            let field = match (target, child.label.as_deref()) {
                ("activity-context", Some("Copy Activity ID" | "Copy Game ID")) => "activityId",
                ("activity-context", Some("Copy Application ID")) => "applicationId",
                ("dev-context", Some("Copy Role ID")) => "roleId",
                ("expression-picker", Some("Copy Emoji ID")) => "emojiId",
                ("expression-picker", Some("Copy Sticker ID")) => "stickerId",
                ("image-context" | "message", Some("Copy Attachment ID")) => "attachmentId",
                _ => continue,
            };
            if let Some(id) = row_id.strip_prefix("devmode-copy-id-") {
                (field, id.to_owned())
            } else {
                let vt = usize::from_ne_bytes(entry.0[24..32].try_into().ok()?);
                if entry.0[..8] != 2u64.to_ne_bytes() || !role_callbacks.contains(&vt) {
                    continue;
                }
                let rc = usize::from_ne_bytes(entry.0[16..24].try_into().ok()?);
                if !crate::utils::sys::is_plausible_ptr(rc) {
                    return None;
                }
                // SAFETY: the matched Copy Role ID callback owns a String after its two Rc counts.
                let id = unsafe { read_string((rc + 24) as *const usize, 20) }?;
                (field, id)
            }
        };
        let id = raw.parse().ok()?;
        if !extensions::is_snowflake(id)
            || raw != id.to_string()
            || subject.is_some_and(|previous| previous != (field, id))
        {
            return None;
        }
        subject = Some((field, id));
    }
    subject
}

fn take_selection(target: &str, ctx: &extensions::LiveUiContext, entries: &[MenuEntry]) -> Option<String> {
    let (channel, message, text) = MESSAGE_SELECTION.take()?;
    (target == "message"
        && channel == ctx.channel_id
        && message == ctx.message_id
        && entries
            .iter()
            .any(|&entry| MenuChild::read(entry).id.as_deref() == Some("search-google")))
    .then_some(text)
}

extern "C" fn record_chat_message_menu_ids(ctx_ptr: *const u8) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        MESSAGE_SELECTION.set(None);
        let addr = ctx_ptr as usize;
        if !crate::utils::sys::is_plausible_ptr(addr) {
            return;
        }
        // Verified in `build_chat_message_context_menu` (`0x103ccc65c` ldp, `0x103cce950` Copy Message ID,
        // `0x103ccd810` Report Message): `[x0 + 0x80]` = `channel_id`, `[x0 + 0x88]` = `message_id`.
        let ids = if cfg!(target_arch = "x86_64") { 0x90 } else { 0x80 };
        let [ch_id, msg_id] = unsafe { ctx_ptr.add(ids).cast::<[u64; 2]>().read() };
        if extensions::is_snowflake(msg_id) {
            extensions::record_hovered_message(msg_id, ch_id, 0);
            let author_id = if extensions::is_snowflake(ch_id) {
                let offset = SELECTION_OFFSET.load(Ordering::Acquire);
                if offset != 0
                    // SAFETY: the locator checked the String field in the live message builder argument.
                    && let Some(text) = unsafe { read_string(ctx_ptr.add(offset).cast(), 16 * 1024) }
                {
                    MESSAGE_SELECTION.set(Some((ch_id, msg_id, text)));
                }
                let message = crate::api::state::query("message", &ch_id.to_string(), &msg_id.to_string());
                if message.is_null() {
                    crate::api::state::hydrate_channel_async(ch_id);
                }
                message["author"]["id"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&id| extensions::is_snowflake(id))
                    .unwrap_or(0)
            } else {
                0
            };
            // Always record the message's author (or 0 on cache miss) so `transform_menu_slice`
            // never leaks a stale `LAST_PROFILE_USER_ID` onto a message menu on cache miss.
            CHAT_MSG_AUTHOR.store(author_id, Ordering::Release);
            CHAT_MSG_AUTHOR_FOR_MSG.store(msg_id, Ordering::Release);
            if author_id != 0 {
                extensions::record_profile_user(author_id);
            }
        }
    }));
}

fn unwrap_tail(image: &Image, mut target: usize) -> usize {
    let Some(code) = image.code() else {
        return target;
    };
    let range = code.base..code.base + code.size;
    for _ in 0..4 {
        if !range.contains(&target) {
            break;
        }
        let next = ops::code(image, target, target + (range.end - target).min(24))
            .into_iter()
            .find_map(|insn| match insn.op {
                Op::Jump(Target::Direct(dest)) => Some(Some(dest)),
                Op::Return | Op::Call(_) | Op::Jump(_) => Some(None),
                _ => None,
            })
            .flatten();
        match next {
            Some(dest) if dest != target => target = dest,
            _ => break,
        }
    }
    target
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
#[allow(clippy::type_complexity)]
fn decode_func_arm64(image: &Image, func: usize) -> Option<((usize, usize), Vec<(usize, Ins)>)> {
    let (from, to) = image.function_bounds(func)?;
    if from != func || to <= from || to - from > 0x20_000 {
        return None;
    }
    let bytes = image.read(from, to - from)?;
    let words = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let at = from + i * 4;
            (at, arm64::decode(u32::from_le_bytes(*chunk), at))
        })
        .collect();
    Some(((from, to), words))
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn is_leaf_menu_item_new(image: &Image, func: usize, check: i64) -> bool {
    let Some(((from, to), words)) = decode_func_arm64(image, func) else {
        return false;
    };
    if words.len() < 15 || words.len() > 80 {
        return false;
    }
    let has_calls = words
        .iter()
        .any(|&(_, ins)| matches!(ins, Ins::Bl(_) | Ins::Blr(_) | Ins::B(_)));
    if has_calls {
        return false;
    }
    let stores_ff = words.iter().any(|&(_, ins)| matches!(ins, Ins::Mov { imm: 0xff, .. }));
    let mut stored = Vec::new();
    flow::walk_with_output::<()>(image, from, to, |insn, state| {
        if let Op::Store { src, mem, size: 1, .. } = insn.op {
            stored.push((state.operand(src), state.address(mem, 0)));
        }
        ControlFlow::Continue(())
    });
    let stores = |argument: u8, offset: i64| {
        stored.contains(&(
            Value::Argument(argument),
            Value::Offset {
                from: Holder::Output,
                offset,
            },
        ))
    };
    stores_ff && stores(1, check) && stores(2, check + 1)
}

// grow_one passes the element size as argument 4 of its slow path.
fn grow_size(image: &Image, grow_one: usize) -> Option<u64> {
    flow::walk(image, grow_one, grow_one + 0x40, |insn, state| {
        match state.argument(4) {
            Value::Constant(size) if size >= 0x100 => ControlFlow::Break(Some(size)),
            _ if insn.at >= grow_one + 0x20 => ControlFlow::Break(None),
            _ => ControlFlow::Continue(()),
        }
    })
    .flatten()
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
/// Locate Phoenix's `Vec<MenuEntry>::extend(dst, src)` (`0x1021cc1a4`) structurally from the
/// callers of `chat_message_menu`: right after building chat message entries (and optionally
/// prepending the 4-emoji quick-reaction header), both the right-click menu and the `...` More
/// button pass the finished `Vec<MenuEntry>` into a small `<= 16`-instruction `extend` wrapper
/// carrying the entry size.
fn locate_menu_extend_arm64(image: &Image, chat_message_menu: usize, entry_size: usize) -> Option<(usize, Vec<usize>)> {
    let mut hits = Vec::new();
    for call_site in image.call_refs(chat_message_menu) {
        let Some((from, to)) = image.function_bounds(call_site) else {
            continue;
        };
        let scan_to = (call_site + 0x60).min(to);
        for (site, raw_callee) in image.calls_in(call_site + 4, scan_to) {
            let callee = unwrap_tail(image, raw_callee);
            if (from..to).contains(&callee) || callee == chat_message_menu {
                continue;
            }
            let Some(((_, _), words)) = decode_func_arm64(image, callee) else {
                continue;
            };
            if words.len() <= 16
                && words
                    .iter()
                    .any(|&(_, ins)| matches!(ins, Ins::Mov { imm, .. } if imm as usize == entry_size))
            {
                hits.push((callee, site + 4));
            }
        }
    }
    let &(extend, _) = hits.first()?;
    hits.iter()
        .all(|&(target, _)| target == extend)
        .then(|| (extend, hits.iter().map(|&(_, at)| at).collect()))
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn locate_arm64(image: &Image) -> Result<Targets, String> {
    let link_refs: Vec<usize> = image
        .find(b"COPY_MESSAGE_LINK")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let id_refs: Vec<usize> = image
        .find(b"COPY_ID_MESSAGE")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();

    let label_anchor = unique_intersection(image, b"COPY_MESSAGE_LINK", b"SPEAK_MESSAGE");
    // Find the unique message menu builder function referencing both COPY_MESSAGE_LINK and COPY_ID_MESSAGE.
    let mut candidates = Vec::new();
    for &link_site in &link_refs {
        let Some((from, to)) = image.function_bounds(link_site) else {
            continue;
        };
        if let Some(&id_site) = id_refs.iter().find(|&&s| (from..to).contains(&s)) {
            candidates.push((from, to, id_site));
        }
    }
    candidates.sort_unstable();
    candidates.dedup_by_key(|c| c.0);
    candidates.retain(|c| Some(c.0) != label_anchor);
    let [(menu_from, menu_to, id_site)] = candidates[..] else {
        return Err(format!(
            "message menu builder not unique ({} candidates)",
            candidates.len()
        ));
    };

    // 1. Locate `join_menu_groups` and `Vec<MenuEntry>::grow_one` from the callees of message_menu.
    let mut joins = Vec::new();
    for (_, raw_target) in image.calls_in(menu_from, menu_to) {
        let target = unwrap_tail(image, raw_target);
        let Some(((f_from, f_to), words)) = decode_func_arm64(image, target) else {
            continue;
        };
        let has_sep = words.iter().any(|&(_, ins)| matches!(ins, Ins::Mov { imm: 4, .. }));
        let has_groups = words.iter().any(|&(_, ins)| matches!(ins, Ins::Mov { imm: 5, .. }));
        if !(has_sep && has_groups) {
            continue;
        }
        let grow = words.windows(8).find_map(|win| {
            let bl = win.iter().find_map(|&(_, ins)| match ins {
                Ins::Bl(t) if !(f_from..f_to).contains(&t) => Some(unwrap_tail(image, t)),
                _ => None,
            })?;
            let writes_sep = win
                .iter()
                .any(|&(_, ins)| matches!(ins, Ins::StoreIndexed { size: 8, .. }));
            writes_sep.then_some(bl)
        });
        if let Some((grow_one, size)) = grow.and_then(|grow_one| Some((grow_one, grow_size(image, grow_one)?)))
            && words
                .iter()
                .any(|&(_, ins)| matches!(ins, Ins::Mov { imm, .. } if imm == size))
        {
            joins.push((target, grow_one, size as usize));
        }
    }
    if joins.is_empty() {
        for (_, raw_target) in image.calls_in(menu_from, menu_to) {
            let target = unwrap_tail(image, raw_target);
            let Some(((f_from, f_to), words)) = decode_func_arm64(image, target) else {
                continue;
            };
            let mut movs = Vec::new();
            flow::walk_outlined::<()>(image, Returns::InRegister, f_from, f_to, |insn, _| {
                if let Op::Immediate { value, .. } = insn.op {
                    movs.push(value);
                }
                ControlFlow::Continue(())
            });
            if !(movs.contains(&4) && movs.contains(&5)) {
                continue;
            }
            for (_, raw_push) in image.calls_in(f_from, f_to) {
                let push = unwrap_tail(image, raw_push);
                if let Some(size) = grow_size(image, push).filter(|&size| {
                    words
                        .iter()
                        .any(|&(_, ins)| matches!(ins, Ins::Mov { rd, imm } if rd != 4 && imm == size))
                }) {
                    joins.push((target, push, size as usize));
                    continue;
                }
                let Some((_, push_words)) = decode_func_arm64(image, push).filter(|(_, w)| w.len() <= 32) else {
                    continue;
                };
                for &(_, ins) in &push_words {
                    let Ins::Bl(grow_one) = ins else {
                        continue;
                    };
                    let Some(size) = grow_size(image, grow_one) else {
                        continue;
                    };
                    if push_words
                        .iter()
                        .any(|&(_, ins)| matches!(ins, Ins::Mov { rd, imm } if rd != 4 && imm == size))
                    {
                        joins.push((target, grow_one, size as usize));
                    }
                }
            }
        }
    }
    joins.sort_unstable();
    joins.dedup();
    let [(join_menu_groups, grow_one, entry_size)] = joins[..] else {
        return Err(format!("join_menu_groups not unique ({} matches)", joins.len()));
    };
    if entry_size > ENTRY_LIMIT {
        return Err(format!("menu entries of {entry_size:#x} bytes"));
    }

    // 2. Locate leaf `MenuItem::new` by BFS over callees shortly after `COPY_ID_MESSAGE`.
    let scan_to = (id_site + 0x90).min(menu_to);
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    for (_, raw_target) in image.calls_in(id_site, scan_to) {
        queue.push_back((unwrap_tail(image, raw_target), 0usize));
    }
    let mut item_news = Vec::new();
    while let Some((func, depth)) = queue.pop_front() {
        if depth > 3 || !visited.insert(func) {
            continue;
        }
        if is_leaf_menu_item_new(image, func, (entry_size - SUBMENU_ITEM_OFFSET - 0x10) as i64) {
            item_news.push(func);
            continue;
        }
        if let Some((from, to)) = image.function_bounds(func).filter(|&(f, _)| f == func) {
            for (_, raw_target) in image.calls_in(from, to) {
                let next = unwrap_tail(image, raw_target);
                if !(from..to).contains(&next) {
                    queue.push_back((next, depth + 1));
                }
            }
        }
    }
    item_news.sort_unstable();
    item_news.dedup();
    let [menu_item_new] = item_news[..] else {
        return Err(format!("MenuItem::new not unique ({} matches)", item_news.len()));
    };

    // 3. Locate `Menu::from_entries` from the group DM menu.
    let menu_from_entries = at_column(image, b"discord-desktop-friends/src/nav/menus/group_dm.rs", 15)
        .and_then(|gdm| locate_from_entries(image, gdm, entry_size))?;

    // 4. Locate chat pane message context menu builder (`COPY_MESSAGE_LINK` ∩ `SPEAK_MESSAGE`)
    //    for passive message_id/channel_id capture, and its downstream `Vec<MenuEntry>::extend`
    //    which handles both chat right-click (with quick-reactions bar) and `...`.
    //    When Phoenix outlines message action labels into a small switch helper, walk up callers
    //    (up to 3 hops) to the unique ancestor that reads `channel_id`/`message_id` at `+0x80`
    //    off its message context parameter.
    let chat_message_menu = label_anchor.map(|start| {
        let reads_message_ctx = |func: usize| -> bool {
            let Some(((from, to), _)) = decode_func_arm64(image, func) else {
                return false;
            };
            flow::walk(image, from, to.min(from + 80 * 4), |insn, state| match insn.op {
                Op::Load { mem, size: 8, .. }
                    if state.load(mem, 0, 8)
                        == (Value::Loaded {
                            from: Holder::Argument(0),
                            offset: 0x80,
                            size: 8,
                        }) =>
                {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            })
            .is_some()
        };
        let mut level = vec![start];
        let mut seen = HashSet::from([start]);
        for _ in 0..=3 {
            let matching: Vec<usize> = level.iter().copied().filter(|&f| reads_message_ctx(f)).collect();
            if let [only] = matching[..] {
                return only;
            }
            let mut next = Vec::new();
            for func in level {
                for site in image.call_refs(func) {
                    if let Some(caller) = image.function_start(site)
                        && seen.insert(caller)
                    {
                        next.push(caller);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        start
    });
    let vec_extend = chat_message_menu.and_then(|addr| locate_menu_extend_arm64(image, addr, entry_size));
    let extend_takes_iter = vec_extend.is_none();
    let menu_extend = vec_extend.map_or_else(
        || {
            let message = chat_message_menu.ok_or("message menu not found")?;
            locate_extend_iter(image, message, entry_size)
        },
        Ok,
    );

    Ok(Targets {
        menu_from_entries,
        menu_extend,
        extend_takes_iter,
        chat_message_menu,
        join_menu_groups,
        grow_one,
        menu_item_new,
        entry_size,
    })
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn locate(image: &Image) -> Result<Targets, String> {
    if image.arm64 {
        locate_arm64(image)
    } else {
        Err("Menu::from_entries locator reads only arm64 code".to_owned())
    }
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn funcs_ref(image: &Image, needle: &[u8]) -> std::collections::BTreeSet<usize> {
    image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect()
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn unique_intersection(image: &Image, a: &[u8], b: &[u8]) -> Option<usize> {
    let fa = funcs_ref(image, a);
    let fb = funcs_ref(image, b);
    let hits: Vec<usize> = fa.intersection(&fb).copied().collect();
    match hits[..] {
        [only] => Some(only),
        _ => None,
    }
}

fn at_column(image: &Image, file: &[u8], col: u32) -> Result<usize, String> {
    match image.functions_at_column(file, col)[..] {
        [(start, _)] => Ok(start),
        ref found => Err(format!(
            "{}:{col} is in {} functions",
            String::from_utf8_lossy(file),
            found.len()
        )),
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
const OUTSIDE_CODE_CALLS: Callees = Callees {
    own: Own::Dropped(Follow::Nothing),
    ..Callees::CODE_CALLS
};

static ROLE_CALLBACKS: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();

fn locate_role_callbacks(image: &Image, item_new: usize) -> Result<Vec<usize>, String> {
    let mut callbacks = Vec::new();
    for site in image
        .find(b"COPY_ID_ROLE")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
    {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        if end - start > 0x200 {
            continue;
        }
        let mut pending = vec![(start, 0)];
        let mut found = HashSet::new();
        while let Some((at, depth)) = pending.pop() {
            let Some((from, to)) = image.function_bounds(at) else {
                continue;
            };
            if to - from > 0x200 {
                continue;
            }
            let calls = image.callees(from, Callees::CODE_CALLS);
            if calls.contains(&item_new) {
                for (_, vt) in flow::addresses(image, from, to) {
                    if image.read_uint(vt + 8, 8) == Some(24)
                        && image.read_uint(vt + 16, 8) == Some(8)
                        && image.slot(vt, Slots::InCode).is_some()
                        && image.slot(vt + 24, Slots::InCode).is_some()
                        && image.slot(vt + 32, Slots::InCode).is_some()
                        && image.slot(vt + 32, Slots::InCode) == image.slot(vt + 40, Slots::InCode)
                    {
                        found.insert(vt);
                    }
                }
            } else if depth < 2 {
                pending.extend(calls.into_iter().map(|callee| (callee, depth + 1)));
            }
        }
        if found.len() > 1 {
            return Err("ambiguous Copy Role ID callback".into());
        }
        callbacks.extend(found);
    }
    callbacks.sort_unstable();
    callbacks.dedup();
    if callbacks.is_empty() {
        return Err("no Copy Role ID callback".into());
    }
    Ok(callbacks)
}

fn locate_selection(image: &Image, message: usize) -> Result<usize, String> {
    const URL: &[u8] = b"https://www.google.com/search?q=";
    let search = gpui::anchor(image, b"search-google")?;
    let (_, end) = image.function_bounds(message).ok_or("no message menu bounds")?;
    if !(message..end).contains(&search) {
        return Err("search-google outside the message menu".into());
    }
    let first = usize::from(!image.arm64);
    let mut offsets = HashSet::new();
    flow::walk_with_output::<()>(image, message, search, |insn, state| {
        let callee = match insn.op {
            Op::Call(Target::Direct(at)) => Some(at),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
            _ => None,
        };
        if let Some(at) = callee
            && let Value::Loaded {
                from: Holder::Argument(0),
                offset,
                size: 8,
            } = state.argument(first)
            && state.argument(first + 1)
                == (Value::Loaded {
                    from: Holder::Argument(0),
                    offset: offset + 8,
                    size: 8,
                })
            && (8..=0x70).contains(&offset)
            && offset % 8 == 0
            && flow::addresses(image, at, at + 0x80)
                .iter()
                .any(|&(_, addr)| image.read(addr + 1, URL.len()) == Some(URL))
        {
            offsets.insert(offset as usize);
        }
        ControlFlow::Continue(())
    });
    match offsets.into_iter().collect::<Vec<_>>()[..] {
        [offset] => Ok(offset),
        _ => Err("message search text not unique".into()),
    }
}

fn locate_builders(image: &Image) -> [(&'static str, Result<usize, String>); 5] {
    let anchored = |key: &[u8]| {
        let site = gpui::anchor(image, key)?;
        image
            .function_start(site)
            .ok_or_else(|| format!("no function around {site:#x}"))
    };
    [
        ("message", anchored(b"message_context_menu")),
        ("user", anchored(b"guild channel user menu")),
        (
            "channel",
            at_column(image, b"discord-desktop-channel-list/src/channel_menu.rs", 84),
        ),
        (
            "gdm",
            at_column(image, b"discord-desktop-friends/src/nav/menus/group_dm.rs", 15),
        ),
        ("guild", anchored(b"[STAFF] Test Guild Report")),
    ]
}

// A Vec push, inlined or not, calls grow_one with the element size and then indexes by it.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn grow_one_x86(image: &Image, calls: impl Iterator<Item = (usize, usize)>) -> Option<(usize, usize)> {
    calls
        .flat_map(|(at, callee)| {
            let push = image.read(callee, 0x60).and_then(|code| {
                Decoder::with_ip(64, code, callee as u64, DecoderOptions::NONE)
                    .into_iter()
                    .find_map(|ins| Some((ins.ip() as usize, gpui::call_target(image, &ins)?)))
            });
            std::iter::once((at, callee)).chain(push)
        })
        .find_map(|(at, grow)| {
            let size = grow_size(image, grow)? as usize;
            Decoder::with_ip(64, image.read(at, 0x20)?, at as u64, DecoderOptions::NONE)
                .into_iter()
                .skip(1)
                .take(4)
                .any(|ins| ins.mnemonic() == Mnemonic::Imul && ins.op_count() == 3 && ins.immediate(2) as usize == size)
                .then_some((grow, size))
        })
}

// A message menu row looks up its label, then builds the row, whose first call is `MenuItem::new`.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn locate_rows_x86(image: &Image, message: usize) -> Result<(usize, usize, usize), String> {
    let (grow_one, entry_size) = grow_one_x86(image, image.branches_of(message, OUTSIDE_CODE_CALLS).into_iter())
        .ok_or("no Vec<MenuEntry>::grow_one in the message menu")?;
    if !(SUBMENU_ITEM_OFFSET + 0x10..=ENTRY_LIMIT).contains(&entry_size) {
        return Err(format!("menu entries of {entry_size:#x} bytes"));
    }
    let labels: HashSet<usize> = image
        .find(b"COPY_ID_MESSAGE")
        .into_iter()
        .flat_map(|string| image.lea_refs(string))
        .filter_map(|site| image.function_start(site))
        .collect();
    let rows: HashSet<usize> = labels
        .iter()
        .flat_map(|&label| image.callers(label))
        .filter_map(|site| {
            let (_, end) = image.function_bounds(site)?;
            image
                .branches(site, end.min(site + 0x80), OUTSIDE_CODE_CALLS)
                .into_iter()
                .find(|&(at, _)| at > site)
                .map(|(_, row)| row)
        })
        .collect();
    let menu_item_new = choose(rows, Survivors::Agree, |row| {
        let &(_, menu_item_new) = image
            .branches_of(row, OUTSIDE_CODE_CALLS)
            .first()
            .ok_or_else(|| format!("the row at {row:#x} calls nothing"))?;
        let stores_check = image.read(menu_item_new, 0x60).is_some_and(|code| {
            Decoder::with_ip(64, code, menu_item_new as u64, DecoderOptions::NONE)
                .into_iter()
                .any(|ins| {
                    ins.mnemonic() == Mnemonic::Mov
                        && ins.op0_kind() == OpKind::Memory
                        && ins.memory_size() == MemorySize::UInt8
                        && ins.memory_displacement64() as usize == entry_size - SUBMENU_ITEM_OFFSET - 0x10
                })
        });
        if !stores_check {
            return Err(format!(
                "MenuItem::new at {menu_item_new:#x} does not set its check byte"
            ));
        }
        Ok(menu_item_new)
    })
    .named("MenuItem::new")?;
    Ok((grow_one, menu_item_new, entry_size))
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn locate_extend_x86(image: &Image, message: usize, entry_size: usize) -> Result<(usize, Vec<usize>), String> {
    let mut shared: Option<HashSet<usize>> = None;
    let mut returns = Vec::new();
    for site in image.call_refs(message) {
        let Some(code) = image.read(site, 0x80) else {
            continue;
        };
        let calls: Vec<(usize, usize)> = Decoder::with_ip(64, code, site as u64, DecoderOptions::NONE)
            .into_iter()
            .filter_map(|ins| Some((gpui::call_target(image, &ins)?, ins.next_ip() as usize)))
            .filter(|&(target, _)| {
                target != message
                    && image
                        .function_bounds(target)
                        .is_some_and(|(start, end)| start == target && end - start <= 0x40)
                    && image.read(target, 0x40).is_some_and(|body| {
                        Decoder::with_ip(64, body, target as u64, DecoderOptions::NONE)
                            .into_iter()
                            .any(|ins| {
                                ins.mnemonic() == Mnemonic::Imul
                                    && ins.op_count() == 3
                                    && ins.immediate(2) as usize == entry_size
                            })
                    })
            })
            .collect();
        let found: HashSet<usize> = calls.iter().map(|&(target, _)| target).collect();
        returns.extend(calls);
        shared = Some(match shared {
            Some(before) => before.intersection(&found).copied().collect(),
            None => found,
        });
    }
    if shared.as_ref().is_none_or(HashSet::is_empty) {
        return locate_extend_iter(image, message, entry_size);
    }
    match shared.unwrap_or_default().into_iter().collect::<Vec<_>>()[..] {
        [extend] => Ok((
            extend,
            returns
                .into_iter()
                .filter(|&(target, _)| target == extend)
                .map(|(_, at)| at)
                .collect(),
        )),
        ref found => Err(format!(
            "Vec<MenuEntry>::extend after the message menu not unique ({} matches)",
            found.len()
        )),
    }
}

// Canary inlines extend into the menu's callers, up to the first call after the Vec became an iterator.
fn locate_extend_iter(image: &Image, message: usize, entry_size: usize) -> Result<(usize, Vec<usize>), String> {
    let calls: Vec<(usize, usize)> = image
        .call_refs(message)
        .into_iter()
        .filter_map(|site| {
            let mut code = ops::code(image, site, site + 0xa0).into_iter();
            code.find(|insn| match insn.op {
                Op::Multiply {
                    by: Operand::Imm(by), ..
                } => by as usize == entry_size,
                Op::Immediate { value, .. } => image.arm64 && value as usize == entry_size,
                _ => false,
            })?;
            code.find_map(|insn| match insn.op {
                Op::Call(Target::Direct(target)) => Some((target, insn.next())),
                Op::Call(Target::Slot(slot)) => Some((image.slot(slot, Slots::InCode)?, insn.next())),
                _ => None,
            })
        })
        .collect();
    match calls[..] {
        [(extend, _), ..] if calls.iter().all(|&(target, _)| target == extend) => {
            Ok((extend, calls.iter().map(|&(_, at)| at).collect()))
        }
        _ => Err(format!(
            "Vec<MenuEntry>::extend after the message menu not unique ({} matches)",
            calls.len()
        )),
    }
}

fn locate_textarea(image: &Image, grow_one: usize) -> Result<(usize, usize), String> {
    let builder = unique_intersection(image, b"TEXTAREA_ACTIONS_SUBMIT_BUTTON", b"paste-as-plain-text")
        .ok_or("text area menu builder not unique")?;
    let (start, end) = image
        .function_bounds(builder)
        .ok_or("text area menu builder bounds unavailable")?;
    let callee = |insn: &ops::Insn| match insn.op {
        Op::Call(Target::Direct(at)) => Some(at),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
        _ => None,
    };
    // The root menu's rows are the vector the builder grows one row at a time.
    let mut rows = HashSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let (Some(target), Value::Stack(at)) = (callee(insn), state.argument(0))
            && (target == grow_one || unwrap_tail(image, target) == grow_one)
        {
            rows.insert(at);
        }
        ControlFlow::Continue(())
    });
    // The rows are moved into the argument of the call that takes them, length last.
    let mut lengths = 0u64;
    let mut moved = HashSet::new();
    let mut calls = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        let length_of_rows =
            |mem, extra| matches!(state.address(mem, extra), Value::Stack(at) if rows.contains(&(at - 16)));
        let mut loaded = 0;
        match insn.op {
            Op::Load {
                dst,
                pair,
                mem,
                size: 8,
            } => {
                if length_of_rows(mem, 0) {
                    loaded |= dst.bit();
                }
                if let Some(pair) = pair
                    && length_of_rows(mem, 8)
                {
                    loaded |= pair.bit();
                }
            }
            Op::Store {
                src,
                pair,
                mem,
                size: 8,
            } => {
                for (src, extra) in [(Some(src), 0), (pair.map(Operand::Reg), 8)] {
                    if let Some(Operand::Reg(reg)) = src
                        && lengths & reg.bit() != 0
                        && let Value::Stack(at) = state.address(mem, extra)
                    {
                        moved.insert(at - 16);
                    }
                }
            }
            Op::Call(_) => {
                if let Some(target) = callee(insn) {
                    let takes_rows = matches!(state.argument(0), Value::Stack(at) if moved.remove(&at));
                    calls.push((insn.at, target, takes_rows));
                }
                lengths = 0;
            }
            _ => {}
        }
        lengths = lengths & !insn.writes | loaded;
        ControlFlow::Continue(())
    });
    let mut sites = calls.iter().filter(|&&(_, _, takes_rows)| takes_rows);
    let &(edit_rows, target, _) = sites
        .next()
        .filter(|_| sites.next().is_none())
        .ok_or("text area menu rows not handed to one call")?;
    // The edit rows are the last group, the group with Send Message Button goes to the same call first.
    let mut first = calls
        .iter()
        .filter(|&&(at, called, _)| called == target && at < edit_rows);
    let found = first
        .next()
        .filter(|_| first.next().is_none())
        .map(|&(at, ..)| (at, target))
        .ok_or("text area menu send button group not handed to one call")?;
    crate::utils::arguments::forwards(image, unwrap_tail(image, target), 1)
        .map_err(|err| err.describe("text area menu"))?;
    Ok(found)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn extend_takes_iter(image: &Image, extend: usize, entry_size: usize) -> bool {
    // The wrapper that takes a Vec turns its length into an end pointer, the inner function gets that pointer.
    !image.read(extend, 0x40).is_some_and(|body| {
        Decoder::with_ip(64, body, extend as u64, DecoderOptions::NONE)
            .into_iter()
            .any(|ins| {
                ins.mnemonic() == Mnemonic::Imul && ins.op_count() == 3 && ins.immediate(2) as usize == entry_size
            })
    })
}

fn locate_from_entries(image: &Image, gdm: usize, entry_size: usize) -> Result<usize, String> {
    let mut found: Vec<usize> = image
        .branches_of(gdm, OUTSIDE_CODE_CALLS)
        .into_iter()
        .filter_map(|(_, call)| {
            let target = match ops::code(image, call, call + 16).first()?.op {
                Op::Jump(Target::Direct(target)) => target,
                Op::Jump(Target::Slot(slot)) => image.slot(slot, Slots::Unchecked)?,
                _ => call,
            };
            let (start, end) = image
                .function_bounds(target)
                .filter(|&(start, end)| start == target && end - start <= 0x1000)?;
            let separator = ops::code(image, start, end).iter().any(|insn| {
                matches!(
                    insn.op,
                    Op::Compare {
                        rhs: Operand::Imm(4),
                        ..
                    }
                ) && matches!(insn.flags, Flags::Compared(Compared { and: false, .. }))
            });
            if !separator {
                return None;
            }
            flow::walk(image, start, end, |insn, state| match insn.op {
                Op::Multiply { src, by, .. }
                    if [state.operand(src), state.operand(by)].contains(&Value::Constant(entry_size as u64)) =>
                {
                    ControlFlow::Break(target)
                }
                _ => ControlFlow::Continue(()),
            })
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [collapse] => Ok(collapse),
        ref found => Err(format!("Menu::from_entries not unique ({} matches)", found.len())),
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn byte_store(ins: &Instruction, value: Option<u8>) -> Option<usize> {
    let stored = match value {
        Some(value) => ins.op1_kind() == OpKind::Immediate8 && ins.immediate8() == value,
        None => ins.op1_kind() == OpKind::Register,
    };
    (ins.mnemonic() == Mnemonic::Mov
        && ins.op0_kind() == OpKind::Memory
        && ins.memory_size() == MemorySize::UInt8
        && !matches!(ins.memory_base(), Register::RSP | Register::RBP)
        && stored)
        .then(|| ins.memory_displacement64() as usize)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn locate_leyline_x86(image: &Image, guild: usize, entry_size: usize) -> Result<Leyline, String> {
    let site = gpui::anchor(image, b"[STAFF] Test Guild Report")?;
    let calls = image.branches_of(guild, OUTSIDE_CODE_CALLS);
    let after: Vec<(usize, usize)> = calls.iter().copied().filter(|(at, _)| *at > site).collect();
    let &(call, row_new) = after.first().ok_or("no row after the staff report label")?;
    let danger = image
        .read(call, 0x40)
        .and_then(|code| {
            Decoder::with_ip(64, code, call as u64, DecoderOptions::NONE)
                .into_iter()
                .find_map(|ins| byte_store(&ins, Some(2)))
        })
        .ok_or("the staff report row is not made red")?;
    let (grow, size) =
        grow_one_x86(image, after[1..].iter().copied().take(4)).ok_or("no row push after the staff report row")?;
    if size == entry_size {
        return Err("the server menu holds mana rows".to_owned());
    }
    if danger >= size || size > LEYLINE_ROW_LIMIT {
        return Err(format!("leyline row of {size:#x} bytes with its color at {danger:#x}"));
    }
    let check = image
        .find(b"hide-muted-channels")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .find(|&at| image.function_start(at) == Some(guild))
        .and_then(|at| calls.iter().find(|(call, _)| *call > at))
        .and_then(|&(_, constructor)| {
            let (start, end) = image.function_bounds(constructor)?;
            let body: Vec<_> =
                Decoder::with_ip(64, image.read(start, end - start)?, start as u64, DecoderOptions::NONE)
                    .into_iter()
                    .collect();
            body.windows(2).find_map(|pair| {
                let offset = byte_store(&pair[0], Some(1))?;
                (byte_store(&pair[1], None) == Some(offset + 1) && offset + 1 < size).then_some(offset)
            })
        });
    let submenu_new = image
        .find(b"mute-guild")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .find(|&at| image.function_start(at) == Some(guild))
        .and_then(|at| calls.iter().find(|(call, _)| *call > at))
        .map(|&(_, constructor)| constructor);
    let submenu_flag = submenu_new.and_then(|constructor| {
        let (start, end) = image.function_bounds(constructor)?;
        let flags: Vec<usize> =
            Decoder::with_ip(64, image.read(start, end - start)?, start as u64, DecoderOptions::NONE)
                .into_iter()
                .filter_map(|ins| byte_store(&ins, Some(1)))
                .collect();
        match flags[..] {
            [flag] if flag < size && flag != danger => Some(flag),
            _ => None,
        }
    });
    let submenu_rows = submenu_new.and_then(|constructor| {
        let (start, end) = image.function_bounds(guild)?;
        let mut id = None;
        let mut builders: Option<HashSet<usize>> = None;
        for ins in Decoder::with_ip(64, image.read(start, end - start)?, start as u64, DecoderOptions::NONE) {
            if ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand() {
                id = Some(ins.ip_rel_memory_address() as usize);
            }
            let Some(target) = gpui::call_target(image, &ins) else {
                continue;
            };
            if let (true, Some(id)) = (target == constructor, id) {
                let found: HashSet<usize> = image
                    .lea_refs(id)
                    .into_iter()
                    .filter_map(|site| image.function_start(site))
                    .filter(|&function| function != guild)
                    .collect();
                builders = Some(match builders {
                    Some(before) => before.intersection(&found).copied().collect(),
                    None => found,
                });
            }
            id = None;
        }
        match builders?.into_iter().collect::<Vec<_>>()[..] {
            [rows] => Some(rows),
            // Canary compares the ids inline, the rows' labels are still strings.
            [] => {
                let mentions = |label: &[u8]| -> HashSet<usize> {
                    image
                        .find(label)
                        .into_iter()
                        .flat_map(|at| image.lea_refs(at))
                        .filter_map(|site| image.function_start(site))
                        .collect()
                };
                let folders = mentions(b"MOVE_TO_FOLDER_FIRST");
                match mentions(b"FORM_LABEL_SUPPRESS_EVERYONE")
                    .into_iter()
                    .filter(|function| folders.contains(function))
                    .collect::<Vec<_>>()[..]
                {
                    [rows] => Some(rows),
                    _ => None,
                }
            }
            _ => None,
        }
    });
    Ok(Leyline {
        row_new,
        grow,
        size,
        danger,
        check,
        submenu_flag: submenu_rows.and(submenu_flag),
        submenu_rows: submenu_flag.and(submenu_rows),
    })
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn locate_guild_click_x86(image: &Image) -> Result<usize, String> {
    let select = at_column(image, b"discord-desktop-channel-list-view/src/guild_menu.rs", 47)?;
    match image.callers_within(select, 1) {
        Bounded::Within(sites) => match sites[..] {
            [site] => image
                .function_start(site)
                .ok_or_else(|| format!("no function around {site:#x}")),
            _ => Err(format!("the server menu choice at {select:#x} has no callers")),
        },
        Bounded::Over => Err(format!(
            "the server menu choice at {select:#x} has more than one caller"
        )),
    }
}

fn header_anchors(image: &Image) -> Result<(usize, usize), String> {
    let site = gpui::anchor(image, b"useFriendsItem")?;
    let builder = image
        .function_start(site)
        .ok_or_else(|| format!("no function around {site:#x}"))?;
    let clicks: HashSet<usize> = image
        .find(b"server menu row has no ")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    let [click] = clicks.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!("the server menu row click is in {} functions", clicks.len()));
    };
    Ok((builder, click))
}

fn locate_header(image: &Image) -> Result<Header, String> {
    let (builder, click) = header_anchors(image)?;
    let direct = |target: Target| match target {
        Target::Direct(target) => Some(target),
        Target::Slot(slot) => image.slot(slot, Slots::InCode),
        Target::Register(_) | Target::Memory(_) => None,
    };
    let callee = |target: Target| direct(target).map(|target| unwrap_tail(image, target));
    let outside_calls = |function: usize| -> Vec<usize> {
        let Some((start, end)) = image.function_bounds(function) else {
            return Vec::new();
        };
        ops::code(image, start, end)
            .into_iter()
            .filter_map(|insn| match insn.op {
                Op::Call(target) | Op::Jump(target @ Target::Direct(_)) => callee(target),
                _ => None,
            })
            .filter(|target| !(start..end).contains(target))
            .collect()
    };
    let called = outside_calls(click);
    let views: HashSet<usize> = image
        .callers(builder)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|function| *function != click && !called.contains(function))
        .collect();
    let [view] = views.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the server menu items at {builder:#x} have {} views",
            views.len()
        ));
    };
    let mut queue: VecDeque<(usize, u8)> = outside_calls(view)
        .into_iter()
        .skip_while(|&target| target != builder)
        .skip(1)
        .map(|target| (target, 1))
        .collect();
    let mut collects = HashSet::new();
    while let Some((function, depth)) = queue.pop_front() {
        if let Some((start, end)) = image.function_bounds(function) {
            let mut stored = Vec::new();
            let mut size = None;
            let found = flow::walk(image, start, end, |insn, state| {
                match insn.op {
                    Op::Store {
                        src: Operand::Imm(0x100..),
                        mem,
                        ..
                    } => stored.push(state.address(mem, 0)),
                    Op::Call(target) => match size {
                        Some(size) => {
                            if let Some(extend) = callee(target) {
                                return ControlFlow::Break((size, extend));
                            }
                        }
                        None => {
                            size = stored
                                .iter()
                                .map(|&at| state.pointee(at))
                                .chain((0..8).map(|n| state.argument(n)))
                                .filter_map(|value| match value {
                                    Value::Constant(value @ 0x100..) => Some(value),
                                    _ => None,
                                })
                                .next_back();
                        }
                    },
                    _ => {}
                }
                ControlFlow::Continue(())
            });
            if let Some((size, extend)) = found
                && let Some(reserve) = outside_calls(extend).into_iter().find(|&reserve| {
                    ops::code(image, reserve, reserve + 0x40)
                        .iter()
                        .take(12)
                        .any(|insn| match insn.op {
                            Op::Immediate { value, .. } => value == size,
                            Op::Store {
                                src: Operand::Imm(value),
                                ..
                            } => value as u64 == size,
                            _ => false,
                        })
                })
            {
                collects.insert((function, size as usize, extend, reserve));
            }
        }
        if depth < 2 {
            queue.extend(outside_calls(function).into_iter().map(|target| (target, depth + 1)));
        }
    }
    let [(rows, size, extend, reserve)] = collects.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the server menu view at {view:#x} collects rows in {} places",
            collects.len()
        ));
    };
    if size > LEYLINE_ROW_LIMIT {
        return Err(format!("server menu rows of {size:#x} bytes"));
    }
    let output = flow::output_register(
        crate::utils::arguments::abi(image).map_err(|refusal| refusal.describe("server menu rows"))?,
    );
    let mut queue = VecDeque::from([(extend, 0u8)]);
    let mut seen = HashSet::new();
    while let Some((function, depth)) = queue.pop_front() {
        if !seen.insert(function) {
            continue;
        }
        let Some((start, end)) = image.function_bounds(function) else {
            continue;
        };
        let mut built: Vec<(usize, i64)> = Vec::new();
        let mut called = false;
        let mut found = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            let row = |at: Value| match at {
                Value::Stack(at) => built
                    .iter()
                    .rev()
                    .find(|&&(_, row)| row <= at && at + 2 <= row + size as i64)
                    .map(|&(row_new, row)| (row_new, at - row)),
                _ => None,
            };
            match insn.op {
                Op::Store {
                    src: Operand::Reg(src),
                    mem,
                    size: 2,
                    ..
                } if called && matches!(state.value(src), Value::Returned(_)) => {
                    found.extend(row(state.address(mem, 0)));
                }
                Op::Call(target) => {
                    let Some(target) = direct(target) else {
                        called = true;
                        return ControlFlow::Continue(());
                    };
                    // Newer builds pass the icon to a setter that takes the row and the icon.
                    let set = matches!(state.argument(1), Value::Returned(_))
                        .then(|| row(state.argument(0)))
                        .flatten()
                        .and_then(|(row_new, at)| {
                            let (from, to) = image.function_bounds(target)?;
                            let mut seen = 0;
                            flow::walk(image, from, to, |insn, state| {
                                seen += 1;
                                match insn.op {
                                    Op::Store {
                                        src: Operand::Reg(src),
                                        mem: mem @ Mem { base: Some(base), .. },
                                        size: 2,
                                        ..
                                    } if state.value(src) == Value::Argument(1)
                                        && state.value(base) == Value::Argument(0) =>
                                    {
                                        ControlFlow::Break(Some((row_new, at + mem.accessed())))
                                    }
                                    _ if seen >= 4 => ControlFlow::Break(None),
                                    _ => ControlFlow::Continue(()),
                                }
                            })
                            .flatten()
                        });
                    match set {
                        Some((row_new, icon)) => {
                            if icon >= 0 && icon + 2 <= size as i64 {
                                found.push((row_new, icon));
                            }
                        }
                        None => {
                            if let Value::Stack(at) = state.value(output) {
                                built.push((unwrap_tail(image, target), at));
                            }
                        }
                    }
                    called = true;
                    return ControlFlow::Continue(());
                }
                _ => {}
            }
            called = false;
            ControlFlow::Continue(())
        });
        if let Some(&(_, icon)) = found.first() {
            if found.iter().any(|&(_, other)| other != icon) {
                return Err(format!("server menu row icons at different offsets in {function:#x}"));
            }
            let row_new = found
                .iter()
                .map(|&(row_new, _)| row_new)
                .find(|&row_new| {
                    found
                        .iter()
                        .all(|&(other, _)| other == row_new || outside_calls(other).contains(&row_new))
                })
                .ok_or_else(|| format!("no plain server menu row constructor in {function:#x}"))?;
            return Ok(Header {
                rows,
                click,
                reserve,
                row_new,
                size,
                icon: icon as usize,
            });
        }
        if depth < 2 {
            queue.extend(outside_calls(function).into_iter().map(|target| (target, depth + 1)));
        }
    }
    Err(format!("no server menu row icon under {extend:#x}"))
}

extern "C" fn record_guild_menu_id(guild_id: u64) {
    extensions::record_active_guild(guild_id);
}

extern "C" fn record_channel_menu_id(channel_id: u64) {
    hint_menu("channel-context");
    LAST_GDM_CHANNEL_ID.store(0, Ordering::Release);
    extensions::record_active_channel(channel_id);
}

extern "C" fn record_gdm_menu_id(channel_id: u64) {
    hint_menu("gdm-context");
    if extensions::is_snowflake(channel_id) {
        LAST_GDM_CHANNEL_ID.store(channel_id, Ordering::Release);
    }
    extensions::record_active_channel(channel_id);
}

extern "C" fn record_user_menu_ids(user_id: u64, a1: usize, a2: usize, opts_ptr: *const u64) {
    hint_menu("user-context");
    extensions::record_profile_user(user_id);
    // Record channel BEFORE guild so uncached channels don't wipe `LAST_GUILD_ID` back to 0.
    if !opts_ptr.is_null() && (opts_ptr as usize) > 0x10000 {
        // SAFETY: `opts_ptr` is `&UserContextMenuOptions`; Phoenix cascades `Option<ChannelId>`
        // `(tag, id)` pairs at `+0x00, +0x20, +0x10, +0x40` (skipping `+0x30`).
        for idx in [0usize, 4, 2, 8] {
            let tag = unsafe { *opts_ptr.add(idx) };
            if (tag & 0xff) == 1 {
                let ch_id = unsafe { *opts_ptr.add(idx + 1) };
                if extensions::is_snowflake(ch_id) {
                    extensions::record_active_channel(ch_id);
                    break;
                }
            }
        }
    }
    if (a1 & 0xff) == 1 && extensions::is_snowflake(a2 as u64) {
        extensions::record_active_guild(a2 as u64);
    } else {
        extensions::record_active_guild(0);
    }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_guild_menu_entry();
    fn eq_channel_menu_entry();
    fn eq_gdm_menu_entry();
    fn eq_user_menu_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_guild_menu_entry}",
    ".p2align 2",
    "{eq_guild_menu_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {rec_guild}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{guild_tramp}"),
    "    br x16",

    ".globl {eq_channel_menu_entry}",
    ".p2align 2",
    "{eq_channel_menu_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {rec_ch}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{ch_tramp}"),
    "    br x16",

    ".globl {eq_gdm_menu_entry}",
    ".p2align 2",
    "{eq_gdm_menu_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {rec_gdm}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{gdm_tramp}"),
    "    br x16",

    ".globl {eq_user_menu_entry}",
    ".p2align 2",
    "{eq_user_menu_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    bl {rec_user}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{user_tramp}"),
    "    br x16",

    rec_guild = sym record_guild_menu_id,
    rec_ch = sym record_channel_menu_id,
    rec_gdm = sym record_gdm_menu_id,
    rec_user = sym record_user_menu_ids,
    guild_tramp = sym GUILD_MENU_TRAMP,
    ch_tramp = sym CHANNEL_MENU_TRAMP,
    gdm_tramp = sym GDM_MENU_TRAMP,
    user_tramp = sym USER_MENU_TRAMP,
    eq_guild_menu_entry = sym eq_guild_menu_entry,
    eq_channel_menu_entry = sym eq_channel_menu_entry,
    eq_gdm_menu_entry = sym eq_gdm_menu_entry,
    eq_user_menu_entry = sym eq_user_menu_entry,
);

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("context_menu: {err}"),
    };
    GROW_ONE.store(targets.grow_one, Ordering::Relaxed);
    MENU_ITEM_NEW.store(targets.menu_item_new, Ordering::Relaxed);
    ENTRY_STRIDE.store(targets.entry_size, Ordering::Relaxed);
    // SAFETY: `targets.menu_from_entries` begins with 4 relocatable prologue instructions
    // and uses ARM64 ABI `(x0 = &mut Vec<MenuEntry>, x8 = sret Menu)`.
    let mut msg = match unsafe {
        Hook::install(
            targets.menu_from_entries,
            eq_menu_from_entries_entry as *const () as usize,
            &MENU_TRAMP,
        )
    } {
        Ok(h) => {
            std::mem::forget(h);
            format!(
                "context_menu: hooked Menu::from_entries at {:#x} (grow={:#x}, item_new={:#x})",
                targets.menu_from_entries, targets.grow_one, targets.menu_item_new
            )
        }
        Err(err) => {
            log(&format!("context_menu: hook failed: {err}"));
            return format!("context_menu: hook failed: {err}");
        }
    };

    // Hook `Vec<MenuEntry>::extend` (chat message right-click with 4-emoji reaction header bar
    // and `...` More button, which bypass `Menu::from_entries`).
    let extend = targets.menu_extend.and_then(|(addr, returns)| {
        crate::utils::arguments::forwards(image, addr, 2).map_err(|err| err.describe("extend"))?;
        let _ = EXTEND_RETURNS.set(returns);
        EXTEND_TAKES_ITER.store(targets.extend_takes_iter, Ordering::Release);
        // SAFETY: `forwards` proved the two arguments, and the entry passes them on with the return address.
        let hook = unsafe { Hook::install(addr, eq_menu_extend_entry as *const () as usize, &MENU_EXTEND_TRAMP) }?;
        std::mem::forget(hook);
        Ok(addr)
    });
    match extend {
        Ok(addr) => msg.push_str(&format!("; extend={:#x}", addr - image.base)),
        Err(err) => msg.push_str(&format!("; extend off: {err}")),
    }

    // Hook passive chat message ID capture so `Menu::from_entries` knows the exact clicked
    // message & channel snowflakes (for deleted-message stripping and MessageLogger actions).
    if let Some(addr) = targets.chat_message_menu {
        match locate_selection(image, addr) {
            Ok(offset) => SELECTION_OFFSET.store(offset, Ordering::Release),
            Err(err) => msg.push_str(&format!("; selection off: {err}")),
        }
        if let Ok(h) =
            unsafe { Hook::install(addr, eq_chat_msg_menu_entry as *const () as usize, &CHAT_MSG_MENU_TRAMP) }
        {
            std::mem::forget(h);
            msg.push_str(&format!("; chat_msg={:#x}", addr - image.base));
        }
    }

    // Install passive right-click entity capture hooks (Guild, Channel, Group DM, Universal User/Member).
    let [_, user, channel, gdm, guild] = locate_builders(image).map(|(_, found)| found.ok());
    let mut captured = Vec::new();
    for (label, target, entry, tramp) in [
        (
            "guild",
            guild,
            eq_guild_menu_entry as *const () as usize,
            &GUILD_MENU_TRAMP,
        ),
        (
            "channel",
            channel,
            eq_channel_menu_entry as *const () as usize,
            &CHANNEL_MENU_TRAMP,
        ),
        ("gdm", gdm, eq_gdm_menu_entry as *const () as usize, &GDM_MENU_TRAMP),
        ("user", user, eq_user_menu_entry as *const () as usize, &USER_MENU_TRAMP),
    ] {
        if let Some(addr) = target
            && let Ok(h) = unsafe { Hook::install(addr, entry, tramp) }
        {
            std::mem::forget(h);
            captured.push(format!("{label}={:#x}", addr - image.base));
        }
    }
    if !captured.is_empty() {
        msg.push_str(&format!("; entity capture [{}]", captured.join(", ")));
    }

    let header = locate_header(image);
    let mut hooked = Vec::new();
    match locate_role_callbacks(image, MENU_ITEM_NEW.load(Ordering::Relaxed)) {
        Ok(callbacks) => {
            let _ = ROLE_CALLBACKS.set(callbacks);
        }
        Err(err) => hooked.push(format!("role menu off: {err}")),
    }
    for (label, target, detour, tramp) in [
        (
            "rows",
            header.clone().map(|found| found.rows),
            eq_guild_header_rows_entry as *const () as usize,
            &HEADER_ROWS_TRAMP,
        ),
        (
            "click",
            header.clone().map(|found| found.click),
            eq_guild_header_click_arm64 as *const () as usize,
            &HEADER_CLICK_TRAMP,
        ),
    ] {
        let hooked_at = target.and_then(|target| {
            // SAFETY: target starts the function its anchor names, the rows entry keeps x0 and x8 for the
            // collector and the click detour forwards all seven argument registers.
            let hook = unsafe { Hook::install(target, detour, tramp) }?;
            std::mem::forget(hook);
            Ok(target)
        });
        hooked.push(match hooked_at {
            Ok(at) => format!("{label}={:#x}", at - image.base),
            Err(err) => format!("{label} off: {err}"),
        });
    }
    if let (Ok(found), true) = (header, HEADER_CLICK_TRAMP.load(Ordering::Acquire) != 0) {
        let _ = HEADER.set(found);
    }
    msg.push_str(&format!("; server header [{}]", hooked.join(", ")));

    let textarea = locate_textarea(image, targets.grow_one).and_then(|(site, target)| {
        let detour = eq_textarea_menu_entry as *const () as usize;
        crate::utils::hook::replace_direct_call(image, site, target, detour, || {
            TEXTAREA_MENU.store(target, Ordering::Release);
            Ok(())
        })?;
        Ok(site)
    });
    match textarea {
        Ok(at) => msg.push_str(&format!("; textarea={:#x}", at - image.base)),
        Err(err) => msg.push_str(&format!("; textarea off: {err}")),
    }
    msg
}

type Rows = *mut RawVecMenuEntry;

#[cfg(target_arch = "x86_64")]
extern "C" fn record_menu_ids_x86(tramp: *const AtomicUsize, a1: usize, a2: usize, a3: usize, a4: usize) {
    if std::ptr::eq(tramp, &CHAT_MSG_MENU_TRAMP) {
        record_chat_message_menu_ids(a1 as *const u8);
    } else if std::ptr::eq(tramp, &USER_MENU_TRAMP) {
        record_user_menu_ids(a1 as u64, a2, a3, a4 as *const u64);
    } else if std::ptr::eq(tramp, &CHANNEL_MENU_TRAMP) {
        record_channel_menu_id(a1 as u64);
    } else if std::ptr::eq(tramp, &GDM_MENU_TRAMP) {
        record_gdm_menu_id(a1 as u64);
    } else if std::ptr::eq(tramp, &GUILD_MENU_TRAMP) {
        record_guild_menu_id(a1 as u64);
    }
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn eq_message_menu_capture();
    fn eq_user_menu_capture();
    fn eq_channel_menu_capture();
    fn eq_gdm_menu_capture();
    fn eq_guild_menu_capture();
}

// Records the ids, then jumps on with every argument register and the stack as they came.
#[cfg(all(target_arch = "x86_64", windows))]
core::arch::global_asm!(
    ".globl eq_message_menu_capture",
    ".p2align 4",
    "eq_message_menu_capture:",
    "    lea r11, [rip + {message}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_user_menu_capture",
    ".p2align 4",
    "eq_user_menu_capture:",
    "    lea r11, [rip + {user}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_channel_menu_capture",
    ".p2align 4",
    "eq_channel_menu_capture:",
    "    lea r11, [rip + {channel}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_gdm_menu_capture",
    ".p2align 4",
    "eq_gdm_menu_capture:",
    "    lea r11, [rip + {gdm}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_guild_menu_capture",
    ".p2align 4",
    "eq_guild_menu_capture:",
    "    lea r11, [rip + {guild}]",
    "    jmp eq_menu_capture_entry",
    ".p2align 4",
    "eq_menu_capture_entry:",
    "    push rcx",
    "    push rdx",
    "    push r8",
    "    push r9",
    "    push r11",
    "    sub rsp, 0x70",
    "    movdqu [rsp + 0x30], xmm0",
    "    movdqu [rsp + 0x40], xmm1",
    "    movdqu [rsp + 0x50], xmm2",
    "    movdqu [rsp + 0x60], xmm3",
    "    mov rax, qword ptr [rsp + 0xc0]",
    "    mov qword ptr [rsp + 0x20], rax",
    "    mov rcx, r11",
    "    call {record}",
    "    movdqu xmm0, [rsp + 0x30]",
    "    movdqu xmm1, [rsp + 0x40]",
    "    movdqu xmm2, [rsp + 0x50]",
    "    movdqu xmm3, [rsp + 0x60]",
    "    add rsp, 0x70",
    "    pop r11",
    "    pop r9",
    "    pop r8",
    "    pop rdx",
    "    pop rcx",
    "    jmp qword ptr [r11]",
    message = sym CHAT_MSG_MENU_TRAMP,
    user = sym USER_MENU_TRAMP,
    channel = sym CHANNEL_MENU_TRAMP,
    gdm = sym GDM_MENU_TRAMP,
    guild = sym GUILD_MENU_TRAMP,
    record = sym record_menu_ids_x86,
);
#[cfg(all(target_arch = "x86_64", not(windows)))]
core::arch::global_asm!(
    ".globl eq_message_menu_capture",
    ".p2align 4",
    "eq_message_menu_capture:",
    "    lea r11, [rip + {message}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_user_menu_capture",
    ".p2align 4",
    "eq_user_menu_capture:",
    "    lea r11, [rip + {user}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_channel_menu_capture",
    ".p2align 4",
    "eq_channel_menu_capture:",
    "    lea r11, [rip + {channel}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_gdm_menu_capture",
    ".p2align 4",
    "eq_gdm_menu_capture:",
    "    lea r11, [rip + {gdm}]",
    "    jmp eq_menu_capture_entry",
    ".globl eq_guild_menu_capture",
    ".p2align 4",
    "eq_guild_menu_capture:",
    "    lea r11, [rip + {guild}]",
    "    jmp eq_menu_capture_entry",
    ".p2align 4",
    "eq_menu_capture_entry:",
    "    push rdi",
    "    push rsi",
    "    push rdx",
    "    push rcx",
    "    push r8",
    "    push r9",
    "    push r11",
    "    sub rsp, 0x80",
    "    movdqu [rsp], xmm0",
    "    movdqu [rsp + 0x10], xmm1",
    "    movdqu [rsp + 0x20], xmm2",
    "    movdqu [rsp + 0x30], xmm3",
    "    movdqu [rsp + 0x40], xmm4",
    "    movdqu [rsp + 0x50], xmm5",
    "    movdqu [rsp + 0x60], xmm6",
    "    movdqu [rsp + 0x70], xmm7",
    "    mov rdi, r11",
    "    call {record}",
    "    movdqu xmm0, [rsp]",
    "    movdqu xmm1, [rsp + 0x10]",
    "    movdqu xmm2, [rsp + 0x20]",
    "    movdqu xmm3, [rsp + 0x30]",
    "    movdqu xmm4, [rsp + 0x40]",
    "    movdqu xmm5, [rsp + 0x50]",
    "    movdqu xmm6, [rsp + 0x60]",
    "    movdqu xmm7, [rsp + 0x70]",
    "    add rsp, 0x80",
    "    pop r11",
    "    pop r9",
    "    pop r8",
    "    pop rcx",
    "    pop rdx",
    "    pop rsi",
    "    pop rdi",
    "    jmp qword ptr [r11]",
    message = sym CHAT_MSG_MENU_TRAMP,
    user = sym USER_MENU_TRAMP,
    channel = sym CHANNEL_MENU_TRAMP,
    gdm = sym GDM_MENU_TRAMP,
    guild = sym GUILD_MENU_TRAMP,
    record = sym record_menu_ids_x86,
);

fn leyline_id(action: LeylineAction) -> String {
    let mut actions = LEYLINE_ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let index = actions.iter().position(|&known| known == action).unwrap_or_else(|| {
        actions.push(action);
        actions.len() - 1
    });
    format!("{LEYLINE_ID_PREFIX}{index}")
}

fn click_leyline_row(id: &str, guild: u64) -> bool {
    let Some(index) = id
        .strip_prefix(LEYLINE_ID_PREFIX)
        .and_then(|index| index.parse::<usize>().ok())
    else {
        return false;
    };
    let Some(action) = LEYLINE_ACTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(index)
        .copied()
    else {
        return false;
    };
    if let LeylineAction::Click(action) = action {
        record_guild_menu_id(guild);
        *LAST_MENU_CONTEXT.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((extensions::live_context(), MenuDetails::default()));
        // SAFETY: action is a leaked RcMenuCallback from callback_for.
        unsafe {
            on_menu_click(
                &raw const (*(action as *const RcMenuCallback)).action,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
    }
    true
}

#[cfg(target_arch = "x86_64")]
fn push_leyline_row(leyline: &Leyline, out: usize, row: Option<(LeylineAction, &str, &serde_json::Value)>) {
    let push = |row: *const u8| {
        // SAFETY: out is the server menu's Vec of rows and grow is the grow_one its staff report row push calls.
        unsafe {
            let grow: extern "C" fn(usize) = core::mem::transmute(leyline.grow);
            let rows = out as *mut RawVecMenuEntry;
            if (*rows).len == (*rows).cap {
                grow(out);
            }
            if (*rows).len < (*rows).cap {
                core::ptr::copy_nonoverlapping(row, (*rows).ptr.add((*rows).len * leyline.size), leyline.size);
                (*rows).len += 1;
            }
        }
    };
    let Some((action, label, meta)) = row else {
        let mut separator = LeylineRow([0; LEYLINE_ROW_LIMIT]);
        separator.0[..8].copy_from_slice(&4u64.to_le_bytes());
        push(separator.0.as_ptr());
        return;
    };
    // SAFETY: row_new is the leyline row constructor called right after the staff report label.
    let row_new: extern "C" fn(*mut u8, *const u8, usize, *const u8, usize) =
        unsafe { core::mem::transmute(leyline.row_new) };
    let id = leyline_id(action);
    let mut row = LeylineRow([0; LEYLINE_ROW_LIMIT]);
    static LABEL_OFFSET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let colored = gpui::menu_label::colored(label, meta).and_then(|text| {
        let offset = LABEL_OFFSET.get_or_init(|| {
            let mut probe = LeylineRow([0; LEYLINE_ROW_LIMIT]);
            let sample = b"equicord-menu-label";
            row_new(probe.0.as_mut_ptr(), b"id".as_ptr(), 2, sample.as_ptr(), sample.len());
            let mut offsets = (0..=leyline.size.checked_sub(size_of::<SharedString>())?)
                .step_by(8)
                .filter(|&i| probe.0[i] as usize == sample.len() && &probe.0[i + 1..][..sample.len()] == sample);
            let at = offsets.next()?;
            offsets.next().is_none().then_some(at)
        });
        offset.map(|at| (at, text))
    });
    let initial = if colored.is_some() { "" } else { label };
    row_new(
        row.0.as_mut_ptr(),
        id.as_ptr(),
        id.len(),
        initial.as_ptr(),
        initial.len(),
    );
    if let Some((at, text)) = colored {
        unsafe { row.0.as_mut_ptr().add(at).cast::<SharedString>().write_unaligned(text) };
    }
    if meta["danger"].as_bool() == Some(true) || meta["color"].as_str() == Some("danger") {
        row.0[leyline.danger] = 2;
    }
    if let (Some(checked), Some(check)) = (meta["checked"].as_bool(), leyline.check) {
        row.0[check] = 1;
        row.0[check + 1] = u8::from(checked);
    }
    if let (LeylineAction::Submenu(_), Some(flag)) = (action, leyline.submenu_flag) {
        row.0[flag] = 1;
    }
    push(row.0.as_ptr());
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_guild_menu_x86(out: usize, a1: usize, guild_id: u64, a3: usize, a4: usize) -> usize {
    record_guild_menu_id(guild_id);
    #[cfg(windows)]
    crate::components::gpui::surface_hooks::guild_menu_requested();
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, u64, usize, usize) -> usize =
        unsafe { core::mem::transmute(GUILD_MENU_TRAMP.load(Ordering::Acquire)) };
    let ret = original(out, a1, guild_id, a3, a4);
    let Some(leyline) = LEYLINE.get() else {
        return ret;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let ctx = extensions::live_context();
        let items: Vec<_> = select_menu_entries(extensions::all_entries(), "guild-context", MAX_INJECTED_ITEMS)
            .into_iter()
            .filter(|ext| entry_matches_context(&ext.meta, &ctx, None))
            .collect();
        let items = rendered_entries("guild-context", &ctx, items, &MenuDetails::default());
        if items.is_empty() {
            return;
        }
        *LAST_MENU_CONTEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some((ctx, MenuDetails::default()));
        push_leyline_row(leyline, out, None);
        for (i, ext) in items.into_iter().enumerate() {
            if i > 0 && ext.meta["separatorBefore"].as_bool() == Some(true) {
                push_leyline_row(leyline, out, None);
            }
            let label = entry_label(&ext);
            let target = if ext.target.is_empty() {
                "guild-context"
            } else {
                &ext.target
            };
            let action =
                if leyline.submenu_flag.is_some() && ext.meta["children"].as_array().is_some_and(|c| !c.is_empty()) {
                    LeylineAction::Submenu(submenu_callback_for(target, &ext.owner, &ext.id, "", 0) as usize)
                } else {
                    LeylineAction::Click(callback_for(
                        target,
                        &ext.owner,
                        &ext.id,
                        label,
                        action_value(&ext.meta).as_deref(),
                    ) as usize)
                };
            push_leyline_row(leyline, out, Some((action, label, &ext.meta)));
        }
    }));
    ret
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_guild_submenu_x86(
    out: usize,
    closure: usize,
    guild_id: u64,
    id: *const u8,
    len: usize,
) -> usize {
    let ours = catch_unwind(AssertUnwindSafe(|| {
        let leyline = LEYLINE.get()?;
        if id.is_null() || len > 64 {
            return None;
        }
        // SAFETY: `(id, len)` is the id of the submenu row Phoenix asks the rows for.
        let id = std::str::from_utf8(unsafe { std::slice::from_raw_parts(id, len) }).ok()?;
        let index: usize = id.strip_prefix(LEYLINE_ID_PREFIX)?.parse().ok()?;
        let LeylineAction::Submenu(action) = *LEYLINE_ACTIONS.lock().unwrap_or_else(|e| e.into_inner()).get(index)?
        else {
            return None;
        };
        // SAFETY: `out` is the sret `Vec` of rows, which an empty `Vec` starts the same way Phoenix starts it.
        unsafe {
            (out as *mut RawVecMenuEntry).write(RawVecMenuEntry {
                cap: 0,
                ptr: core::ptr::NonNull::<LeylineRow>::dangling().as_ptr().cast(),
                len: 0,
            })
        };
        record_guild_menu_id(guild_id);
        // SAFETY: action is a leaked RcSubmenuCallback from submenu_callback_for.
        let act = unsafe { &(*(action as *const RcSubmenuCallback)).action };
        submenu_rows(act, |row| {
            let row = row.map(|row| {
                let action = match row.path {
                    Some(path) => LeylineAction::Submenu(submenu_callback_for(
                        &act.target,
                        &act.owner,
                        &act.id,
                        &path,
                        act.depth + 1,
                    ) as usize),
                    None => LeylineAction::Click(callback_for(
                        &act.target,
                        &act.owner,
                        row.id,
                        row.label,
                        action_value(row.meta).as_deref(),
                    ) as usize),
                };
                (action, row.label, row.meta)
            });
            push_leyline_row(leyline, out, row);
        });
        Some(())
    }));
    if let Ok(Some(())) = ours {
        return out;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, u64, *const u8, usize) -> usize =
        unsafe { core::mem::transmute(GUILD_SUBMENU_TRAMP.load(Ordering::Acquire)) };
    original(out, closure, guild_id, id, len)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_guild_click_x86(closure: *const u8, a1: usize, a2: usize, a3: usize) {
    let ours = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the click closure holds the row id as a SharedString, then the server id.
        let (id, guild) = unsafe {
            (
                read_shared_string(closure)?,
                closure.add(0x18).cast::<u64>().read_unaligned(),
            )
        };
        Some(click_leyline_row(&id, guild))
    }));
    if let Ok(Some(true)) = ours {
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const u8, usize, usize, usize) =
        unsafe { core::mem::transmute(GUILD_CLICK_TRAMP.load(Ordering::Acquire)) };
    original(closure, a1, a2, a3)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_guild_header_rows_x86(out: Rows, items: *const usize) -> Rows {
    // SAFETY: the rows iterator holds the items' start and end, the view, then a pointer to the server id.
    let guild = unsafe { (*items.add(3) as *const u64).read() };
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(Rows, *const usize) -> Rows =
        unsafe { core::mem::transmute(HEADER_ROWS_TRAMP.load(Ordering::Acquire)) };
    let ret = original(out, items);
    guild_header_rows(out, guild);
    ret
}

extern "C" fn guild_header_rows(out: Rows, guild: u64) {
    let Some(header) = HEADER.get() else {
        return;
    };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        record_guild_menu_id(guild);
        let ctx = extensions::live_context();
        let entries: Vec<_> = select_menu_entries(extensions::all_entries(), "guild-header-popout", MAX_INJECTED_ITEMS)
            .into_iter()
            .filter(|ext| entry_matches_context(&ext.meta, &ctx, None))
            .collect();
        let entries = rendered_entries("guild-header-popout", &ctx, entries, &MenuDetails::default());
        if entries.is_empty() {
            return;
        }
        *LAST_MENU_CONTEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some((ctx, MenuDetails::default()));
        // SAFETY: reserve is `Vec<row>::reserve(&mut rows, additional)` and row_new is the row constructor
        // `(sret, id ptr, id len, &label)` the rows are collected with. Both were read from the rows collector. The
        // constructor copies the id and moves the label out, so each owned label is handed over once.
        let reserve = unsafe { core::mem::transmute::<usize, extern "C-unwind" fn(Rows, usize)>(header.reserve) };
        reserve(out, entries.len());
        for ext in entries {
            let label = entry_label(&ext);
            let target = if ext.target.is_empty() {
                "guild-header-popout"
            } else {
                &ext.target
            };
            let id = leyline_id(LeylineAction::Click(callback_for(
                target,
                &ext.owner,
                &ext.id,
                label,
                action_value(&ext.meta).as_deref(),
            ) as usize));
            let mut row = LeylineRow([0; LEYLINE_ROW_LIMIT]);
            // SAFETY: as above.
            #[cfg(target_arch = "x86_64")]
            unsafe {
                let row_new: extern "C-unwind" fn(*mut u8, *const u8, usize, *const SharedString) =
                    core::mem::transmute(header.row_new);
                row_new(
                    row.0.as_mut_ptr(),
                    id.as_ptr(),
                    id.len(),
                    &gpui::menu_label::label(label, &ext.meta),
                );
            }
            // SAFETY: as above.
            #[cfg(target_arch = "aarch64")]
            unsafe {
                eq_call_header_row_new(
                    header.row_new,
                    row.0.as_mut_ptr(),
                    id.as_ptr(),
                    id.len(),
                    &gpui::menu_label::label(label, &ext.meta),
                )
            };
            if let Some(icon) = icon_id(&ext.meta) {
                row.0[header.icon..header.icon + 2].copy_from_slice(&icon.to_le_bytes());
            }
            // SAFETY: `out` is the collected Vec of rows and reserve made room for every entry.
            unsafe {
                let rows = &mut *out;
                if rows.len < rows.cap {
                    core::ptr::copy_nonoverlapping(row.0.as_ptr(), rows.ptr.add(rows.len * header.size), header.size);
                    rows.len += 1;
                }
            }
        }
    }));
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_guild_header_click_x86(closure: *const u8, id: *const u8, cx: usize) {
    let ours = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the click closure holds the server id at +0x10 and `id` is the clicked row's SharedString.
        let (id, guild) = unsafe {
            (
                read_shared_string(id)?,
                closure.add(0x10).cast::<u64>().read_unaligned(),
            )
        };
        Some(click_leyline_row(&id, guild))
    }));
    if let Ok(Some(true)) = ours {
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*const u8, *const u8, usize) =
        unsafe { core::mem::transmute(HEADER_CLICK_TRAMP.load(Ordering::Acquire)) };
    original(closure, id, cx)
}

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn eq_guild_header_click_arm64(
    guild: u64,
    id: *const u8,
    len: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) {
    let ours = catch_unwind(AssertUnwindSafe(|| {
        if id.is_null() || len > 256 {
            return None;
        }
        // SAFETY: the click takes the server id, then the clicked row's id as a string slice.
        let id = std::str::from_utf8(unsafe { std::slice::from_raw_parts(id, len) }).ok()?;
        Some(click_leyline_row(id, guild))
    }));
    if let Ok(Some(true)) = ours {
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(u64, *const u8, usize, usize, usize, usize, usize) =
        unsafe { core::mem::transmute(HEADER_CLICK_TRAMP.load(Ordering::Acquire)) };
    original(guild, id, len, a3, a4, a5, a6)
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn eq_menu_extend_entry();
}

// Passes the return address on as a third argument. Every other caller of extend appends one part of a menu.
#[cfg(all(target_arch = "x86_64", windows))]
core::arch::global_asm!(
    ".globl eq_menu_extend_entry",
    ".p2align 4",
    "eq_menu_extend_entry:",
    "    mov r8, qword ptr [rsp]",
    "    jmp {detour}",
    detour = sym eq_menu_extend,
);
#[cfg(all(target_arch = "x86_64", not(windows)))]
core::arch::global_asm!(
    ".globl eq_menu_extend_entry",
    ".p2align 4",
    "eq_menu_extend_entry:",
    "    mov rdx, qword ptr [rsp]",
    "    jmp {detour}",
    detour = sym eq_menu_extend,
);

extern "C-unwind" fn eq_menu_extend(dst: Rows, src: Rows, from: usize) {
    if EXTEND_RETURNS.get().is_some_and(|returns| returns.contains(&from)) {
        if EXTEND_TAKES_ITER.load(Ordering::Acquire) {
            let stride = ENTRY_STRIDE.load(Ordering::Relaxed);
            // SAFETY: both callers pass a fresh `vec::IntoIter`: buffer, next row, capacity, end.
            unsafe {
                let iter = src.cast::<[usize; 4]>();
                let [buffer, _, cap, end] = *iter;
                let mut rows = RawVecMenuEntry {
                    cap,
                    ptr: buffer as *mut u8,
                    len: (end - buffer) / stride,
                };
                eq_transform_menu_extend(dst, &mut rows);
                let buffer = rows.ptr as usize;
                *iter = [buffer, buffer, rows.cap, buffer + rows.len * stride];
            }
        } else {
            eq_transform_menu_extend(dst, src);
        }
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(Rows, Rows) =
        unsafe { core::mem::transmute(MENU_EXTEND_TRAMP.load(Ordering::Acquire)) };
    original(dst, src)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_textarea_menu_x86(entries: Rows) -> usize {
    transform_menu_vec_inner(entries);
    // SAFETY: set before the call site is patched.
    let original: extern "C-unwind" fn(Rows) -> usize =
        unsafe { core::mem::transmute(TEXTAREA_MENU.load(Ordering::Acquire)) };
    original(entries)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn eq_menu_from_entries_x86(out: Rows, entries: Rows) -> Rows {
    transform_menu_vec_inner(entries);
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(Rows, Rows) -> Rows =
        unsafe { core::mem::transmute(MENU_TRAMP.load(Ordering::Acquire)) };
    original(out, entries)
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    let builders = locate_builders(image);
    let rows = builders[0]
        .1
        .clone()
        .and_then(|message| locate_rows_x86(image, message));
    let (grow_one, menu_item_new, entry_size) = match rows {
        Ok(found) => found,
        Err(err) => return format!("context_menu: {err}"),
    };
    GROW_ONE.store(grow_one, Ordering::Relaxed);
    MENU_ITEM_NEW.store(menu_item_new, Ordering::Relaxed);
    ENTRY_STRIDE.store(entry_size, Ordering::Relaxed);
    let extend = builders[0]
        .1
        .clone()
        .and_then(|message| locate_extend_x86(image, message, entry_size))
        .map(|(extend, returns)| {
            let _ = EXTEND_RETURNS.set(returns);
            EXTEND_TAKES_ITER.store(extend_takes_iter(image, extend, entry_size), Ordering::Release);
            extend
        });
    let from_entries = builders[3]
        .1
        .clone()
        .and_then(|gdm| locate_from_entries(image, gdm, entry_size));
    let leyline = builders[4]
        .1
        .clone()
        .and_then(|guild| locate_leyline_x86(image, guild, entry_size));
    let guild_click = leyline.clone().and_then(|_| locate_guild_click_x86(image));
    let submenu_rows = leyline
        .clone()
        .and_then(|found| found.submenu_rows.ok_or_else(|| "no server menu submenus".to_owned()));
    let header = locate_header(image);
    let [message, user, channel, gdm, guild] = builders.map(|(_, found)| found);
    let capture =
        |found: Result<usize, String>, entry: unsafe extern "C" fn()| (found, None, entry as *const () as usize);
    let guild = if leyline.is_ok() {
        (guild, Some(5), eq_guild_menu_x86 as *const () as usize)
    } else {
        capture(guild, eq_guild_menu_capture)
    };
    let mut hooked = Vec::new();
    match locate_role_callbacks(image, MENU_ITEM_NEW.load(Ordering::Relaxed)) {
        Ok(callbacks) => {
            let _ = ROLE_CALLBACKS.set(callbacks);
        }
        Err(err) => hooked.push(format!("role menu off: {err}")),
    }
    if let Ok(at) = message {
        match locate_selection(image, at) {
            Ok(offset) => SELECTION_OFFSET.store(offset, Ordering::Release),
            Err(err) => hooked.push(format!("selection off: {err}")),
        }
    }
    for (label, (found, arguments, detour), tramp) in [
        (
            "extend",
            (extend, Some(2), eq_menu_extend_entry as *const () as usize),
            &MENU_EXTEND_TRAMP,
        ),
        (
            "from_entries",
            (from_entries, Some(2), eq_menu_from_entries_x86 as *const () as usize),
            &MENU_TRAMP,
        ),
        (
            "guild_click",
            (guild_click, Some(4), eq_guild_click_x86 as *const () as usize),
            &GUILD_CLICK_TRAMP,
        ),
        (
            "guild_submenus",
            (submenu_rows, Some(5), eq_guild_submenu_x86 as *const () as usize),
            &GUILD_SUBMENU_TRAMP,
        ),
        (
            "header_rows",
            (
                header.clone().map(|found| found.rows),
                Some(2),
                eq_guild_header_rows_x86 as *const () as usize,
            ),
            &HEADER_ROWS_TRAMP,
        ),
        (
            "header_click",
            (
                header.clone().map(|found| found.click),
                Some(3),
                eq_guild_header_click_x86 as *const () as usize,
            ),
            &HEADER_CLICK_TRAMP,
        ),
        (
            "message",
            capture(message, eq_message_menu_capture),
            &CHAT_MSG_MENU_TRAMP,
        ),
        ("user", capture(user, eq_user_menu_capture), &USER_MENU_TRAMP),
        (
            "channel",
            capture(channel, eq_channel_menu_capture),
            &CHANNEL_MENU_TRAMP,
        ),
        ("gdm", capture(gdm, eq_gdm_menu_capture), &GDM_MENU_TRAMP),
        ("guild", guild, &GUILD_MENU_TRAMP),
    ] {
        let hooked_at = found.and_then(|target| {
            if let Some(arguments) = arguments {
                crate::utils::arguments::forwards(image, target, arguments)
                    .map_err(|refusal| refusal.describe(label))?;
            }
            // SAFETY: target starts the function its anchor names. A detour with an argument count forwards every
            // argument the target reads, a capture entry keeps every argument register and the stack.
            let hook = unsafe { Hook::install(target, detour, tramp) }?;
            std::mem::forget(hook);
            Ok(target)
        });
        hooked.push(match hooked_at {
            Ok(at) => format!("{label}={:#x}", at - image.base),
            Err(err) => format!("{label} off: {err}"),
        });
    }
    if let (Ok(mut found), true) = (leyline, GUILD_CLICK_TRAMP.load(Ordering::Acquire) != 0) {
        if GUILD_SUBMENU_TRAMP.load(Ordering::Acquire) == 0 {
            found.submenu_flag = None;
        }
        let _ = LEYLINE.set(found);
    }
    if let (Ok(found), true) = (header, HEADER_CLICK_TRAMP.load(Ordering::Acquire) != 0) {
        let _ = HEADER.set(found);
    }
    let textarea = locate_textarea(image, grow_one).and_then(|(site, target)| {
        let detour = eq_textarea_menu_x86 as *const () as usize;
        crate::utils::hook::replace_direct_call(image, site, target, detour, || {
            TEXTAREA_MENU.store(target, Ordering::Release);
            Ok(())
        })?;
        Ok(site)
    });
    hooked.push(match textarea {
        Ok(at) => format!("textarea={:#x}", at - image.base),
        Err(err) => format!("textarea off: {err}"),
    });
    format!(
        "context_menu: hooked [{}] (grow={:#x}, item_new={:#x})",
        hooked.join(", "),
        grow_one - image.base,
        menu_item_new - image.base
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn rows_that_differ_only_in_their_label_report_their_own() {
        // SAFETY: callback_for hands out leaked callbacks that live for the whole process.
        let label_of = |cb: *const super::RcMenuCallback| unsafe { (*cb).action.label.clone() };
        let pin = super::callback_for("message", "nobody", "pin", "Pin", None);
        let unpin = super::callback_for("message", "nobody", "pin", "Unpin", None);
        assert_ne!(pin, unpin);
        assert_eq!(label_of(pin), "Pin");
        assert_eq!(label_of(unpin), "Unpin");
        assert_eq!(super::callback_for("message", "nobody", "pin", "Pin", None), pin);
        for count in 0..100 {
            super::callback_for("message", "nobody", "count", &count.to_string(), None);
        }
        let shown = super::callback_for("message", "nobody", "count", "99", None);
        assert_eq!(label_of(shown), "99");
    }

    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    fn row(id: &str) -> MenuEntry {
        let mut entry = MenuEntry([0xff; ENTRY_LIMIT]);
        entry.0[0..8].copy_from_slice(&2u64.to_le_bytes());
        let at = ITEM_OFFSET + ITEM_ID_OFFSET;
        entry.0[at] = id.len() as u8;
        entry.0[at + 1..at + 1 + id.len()].copy_from_slice(id.as_bytes());
        entry
    }

    #[test]
    fn copy_id_rows_identify_only_one_subject_on_the_matching_menu() {
        let action = |label: &str, id: &'static str| {
            let mut entry = row("");
            let at = ITEM_OFFSET + ITEM_LABEL_OFFSET;
            entry.0[at] = label.len() as u8;
            entry.0[at + 1..at + 1 + label.len()].copy_from_slice(label.as_bytes());
            let at = ITEM_OFFSET + ITEM_ID_OFFSET;
            entry.0[at..at + 8].copy_from_slice(&24usize.to_ne_bytes());
            entry.0[at + 8..at + 16].copy_from_slice(&(id.as_ptr() as usize).to_ne_bytes());
            entry.0[at + 16..at + 24].copy_from_slice(&id.len().to_ne_bytes());
            entry
        };
        for (target, key, field) in [
            ("expression-picker", "open-emoji-444444444444444444", "emojiId"),
            ("expression-picker", "sticker-444444444444444444", "stickerId"),
            ("image-context", "save-attachment-444444444444444444", "attachmentId"),
            (
                "activity-context",
                "activity-card-menu-444444444444444444",
                "activityId",
            ),
            (
                "image-context",
                "attachment-link-context-444444444444444444",
                "attachmentId",
            ),
            ("guild-settings-role-context", "role-444444444444444444", "roleId"),
        ] {
            let entry = action("Open", key);
            assert_eq!(
                menu_subject(target, &[entry, entry], &[]),
                Some((field, 444444444444444444))
            );
        }
        let text = String::from("444444444444444444");
        let callback = [1, 1, text.len(), text.as_ptr() as usize, text.len()];
        let mut role = action("Copy Role ID", "");
        role.0[16..24].copy_from_slice(&(callback.as_ptr() as usize).to_ne_bytes());
        role.0[24..32].copy_from_slice(&123usize.to_ne_bytes());
        assert_eq!(
            menu_subject("dev-context", &[role], &[123]),
            Some(("roleId", 444444444444444444))
        );
        assert_eq!(menu_subject("dev-context", &[role], &[456]), None);
        let mut picker = action("Copy Emoji ID", "copy-emoji-id");
        picker.0[16..32].copy_from_slice(&role.0[16..32]);
        assert_eq!(
            menu_subject("expression-picker", &[picker], &[123]),
            Some(("emojiId", 444444444444444444))
        );
        assert_eq!(menu_subject("expression-picker", &[picker], &[456]), None);
        let emoji = action("Copy Emoji ID", "devmode-copy-id-111111111111111111");
        let sticker = action("Copy Sticker ID", "devmode-copy-id-222222222222222222");
        let image = action("Copy Attachment ID", "devmode-copy-id-333333333333333333");
        assert_eq!(
            menu_subject("expression-picker", &[emoji], &[]),
            Some(("emojiId", 111111111111111111))
        );
        assert_eq!(
            menu_subject("expression-picker", &[sticker], &[]),
            Some(("stickerId", 222222222222222222))
        );
        assert_eq!(
            menu_subject("image-context", &[image], &[]),
            Some(("attachmentId", 333333333333333333))
        );
        assert_eq!(menu_subject("expression-picker", &[emoji, sticker], &[]), None);
        assert_eq!(menu_subject("message", &[emoji], &[]), None);
        assert_eq!(
            menu_subject("expression-picker", &[action("Copy Emoji ID", "copy-item-id")], &[]),
            None
        );
        assert_eq!(
            menu_subject(
                "expression-picker",
                &[action("Copy Emoji ID", "devmode-copy-id-1")],
                &[]
            ),
            None
        );
        assert_eq!(menu_subject("dev-context", &[action("Copy Role ID", "")], &[]), None);
    }

    fn ids(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|&entry| MenuChild::read(entry).id.unwrap_or_else(|| "-".to_owned()))
            .collect()
    }

    #[test]
    fn ts_patches_lay_out_the_rows_they_were_shown_and_find_them_again_on_a_second_pass() {
        let handler = gateway::before(gateway::Owner::new(), PATCH_EVENT, |_, data| {
            let mut data: serde_json::Value = serde_json::from_str(data).unwrap();
            if data["navId"] != "ts-test-menu" {
                return Verdict::Pass;
            }
            let mut groups = data["children"].take();
            groups[0][0]["label"] = json!("Answer");
            data["children"] = json!([[groups[1][1]], [groups[0][0], { "native": 99 }]]);
            Verdict::Replace(data.to_string())
        });
        let mut entries = vec![
            row("reply"),
            separator_entry(),
            row("copy-link"),
            row("copy-id"),
            separator_entry(),
            row("delete"),
        ];
        let ctx = extensions::LiveUiContext::default();
        assert!(js_patch_menu(
            "ts-test-menu",
            &mut entries,
            &ctx,
            &MenuDetails::default()
        ));
        assert_eq!(ids(&entries), ["copy-id", "-", "reply"]);
        assert_eq!(MenuChild::read(entries[2]).label.as_deref(), Some("Answer"));
        assert!(js_patch_menu(
            "ts-test-menu",
            &mut entries,
            &ctx,
            &MenuDetails::default()
        ));
        assert_eq!(ids(&entries), ["copy-id", "-", "reply"]);
        assert_eq!(MenuChild::read(entries[2]).label.as_deref(), Some("Answer"));
        gateway::remove(handler);
    }

    #[test]
    fn patches_edit_groups_of_rows() {
        fn patch(children: &mut Vec<Vec<MenuChild>>, _: &extensions::LiveUiContext) {
            let group = find_group_children_by_child_id(&["copy"], children, true).unwrap();
            group.retain(|child| child.id.as_deref() != Some("copy-link"));
            children.retain(|group| group.iter().all(|child| child.id.as_deref() != Some("delete")));
        }
        #[allow(clippy::ptr_arg)]
        fn global(menu: &str, children: &mut Vec<Vec<MenuChild>>, _: &extensions::LiveUiContext) {
            if menu == "test-menu" {
                children.reverse();
            }
        }

        let menu = [
            row("reply"),
            separator_entry(),
            row("copy-link"),
            row("copy-id"),
            separator_entry(),
            row("delete"),
        ];
        let mut entries = menu.to_vec();
        let ctx = extensions::LiveUiContext::default();
        add_context_menu_patch(&["test-menu"], patch);
        add_context_menu_patch(&["test-menu"], patch);
        add_global_context_menu_patch(global);
        assert!(patch_menu("test-menu", &mut entries, &ctx));
        assert_eq!(ids(&entries), ["copy-id", "-", "reply"]);
        assert_eq!(remove_context_menu_patch(&["test-menu", "other"], patch), [true, false]);
        assert!(remove_global_context_menu_patch(global));
        assert!(!remove_global_context_menu_patch(global));
        assert!(!patch_menu("test-menu", &mut entries, &ctx));
    }

    #[test]
    fn classifies_context_menu_targets() {
        let s = |items: &[&str]| items.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let classify_menu = |labels: &[String]| super::classify_menu(labels, &[]);
        assert_eq!(
            classify_menu(&s(&["Reply", "Copy Message Link", "Delete Message"])),
            Some("message")
        );
        assert_eq!(
            classify_menu(&s(&["Profile", "Message", "Copy User ID"])),
            Some("user-context")
        );
        assert_eq!(classify_menu(&s(&["Switch Accounts", "Copy User ID"])), Some("account"));
        assert_eq!(
            classify_menu(&s(&["Leave Thread", "Copy Channel ID"])),
            Some("thread-context")
        );
        assert_eq!(
            classify_menu(&s(&["Mute Channel", "Edit Channel", "Copy Channel ID"])),
            Some("channel-context")
        );
        assert_eq!(
            classify_menu(&s(&["Mute Channel", "Leave Group", "Copy Channel ID"])),
            Some("gdm-context")
        );
        assert_eq!(
            classify_menu(&s(&["Edit Category", "Delete Category", "Copy Category ID"])),
            Some("channel-category-context")
        );
        assert_eq!(
            classify_menu(&s(&["Server Settings", "Mute Server", "Leave Server"])),
            Some("guild-context")
        );
        for label in [
            "Mark Folder As Read",
            "Folder Settings",
            "Collapse Folder",
            "Delete Folder",
        ] {
            assert_eq!(classify_menu(&s(&[label])), Some("folder-context"));
        }
        assert_eq!(
            classify_menu(&s(&["Copy Image", "Save Image", "Copy Image Link"])),
            Some("image-context")
        );
        assert_eq!(classify_menu(&s(&["Join Activity"])), Some("activity-context"));
        assert_eq!(
            classify_menu(&s(&["Edit Role", "Copy Role ID"])),
            Some("guild-settings-role-context")
        );
        assert_eq!(classify_menu(&s(&["Copy Role ID"])), Some("dev-context"));
        assert_eq!(
            classify_menu(&s(&["Watch Stream", "Stream Volume"])),
            Some("stream-context")
        );
        assert_eq!(
            classify_menu(&s(&["Upload a File", "Create Poll", "Create Thread"])),
            Some("channel-attach")
        );
        assert_eq!(
            classify_menu(&s(&["Copy Emoji", "Open Emoji Image Link"])),
            Some("expression-picker")
        );
        assert_eq!(
            classify_menu(&s(&["Favorite GIF", "Copy GIF Link"])),
            Some("gif-picker")
        );
        assert_eq!(
            classify_menu(&s(&["Accept Quest", "Claim Reward"])),
            Some("quests-entry")
        );
        assert_eq!(
            classify_menu(&s(&["Play Sound", "Favorite Sound"])),
            Some("sound-button-context")
        );
        assert_eq!(
            classify_menu(&s(&["Toggle Detection", "Remove Game"])),
            Some("registered-game-overflow-menu")
        );
        assert_eq!(
            classify_menu(&s(&["Hide Member List"])),
            Some("vc-collapsible-ui-toolbar-menu")
        );
        assert_eq!(
            classify_menu(&s(&["Online", "Idle", "Do Not Disturb"])),
            Some("account")
        );
        assert_eq!(
            classify_menu(&s(&["Appearance", "Voice & Video", "Log Out"])),
            Some("user-settings-cog")
        );
        assert_eq!(classify_menu(&s(&["Cut", "Copy", "Paste"])), Some("textarea-context"));
        assert_eq!(classify_menu(&s(&["Unrelated Option"])), None);
        assert_eq!(classify_menu(&[]), None);

        for menu in [
            "user-context",
            "channel-context",
            "channel-category-context",
            "thread-context",
            "gdm-context",
            "image-context",
            "expression-picker",
        ] {
            assert!(nav_ids(menu).is_empty(), "{menu}");
            assert!(target_matches_menu(menu, menu));
        }
        for (menu, expected_targets) in [
            ("message", &["message", "message-actions"][..]),
            ("guild-context", &["guild-context", "guild-header-popout"][..]),
            ("folder-context", &["folder-context"][..]),
            (
                "attachment-link-context",
                &["image-context", "attachment-context", "attachment-link-context"][..],
            ),
            ("dev-context", &["dev-context", "role-context"][..]),
            (
                "activity-context",
                &["activity-context", "activity-menu", "activity-context-menu"][..],
            ),
            (
                "guild-settings-role-context",
                &["guild-settings-role-context", "role-context", "dev-context"][..],
            ),
            ("stream-context", &["stream-context"][..]),
            ("channel-attach", &["channel-attach"][..]),
            ("gif-picker", &["gif-picker"][..]),
            ("quests-entry", &["quests-entry"][..]),
            ("sound-button-context", &["sound-button-context"][..]),
            ("registered-game-overflow-menu", &["registered-game-overflow-menu"][..]),
            (
                "vc-collapsible-ui-toolbar-menu",
                &["vc-collapsible-ui-toolbar-menu"][..],
            ),
            ("account", &["account"][..]),
            ("user-settings-cog", &["user-settings-cog"][..]),
            ("textarea-context", &["textarea-context"][..]),
        ] {
            for &entry_target in expected_targets {
                assert!(
                    target_matches_menu(menu, entry_target),
                    "{menu} should match {entry_target}"
                );
            }
        }
        assert!(!target_matches_menu("user-context", "gdm-context"));
        assert!(!target_matches_menu("folder-context", "guild-context"));
        assert!(!target_matches_menu("folder-context", "guild-header-popout"));
        assert!(!target_matches_menu("guild-context", "folder-context"));
        assert!(!target_matches_menu("channel-context", "gdm-context"));
        assert!(!target_matches_menu("channel-context", "channel-category-context"));

        // Verify deduplication by (owner, id) and (owner, label) across aliased targets.
        let mk = |owner: &str, target: &str, id: &str, label: &str| extensions::ExtensionEntry {
            slot: "context_menu".to_owned(),
            target: target.to_owned(),
            id: id.to_owned(),
            owner: owner.to_owned(),
            meta: serde_json::json!({ "label": label }),
            hidden: false,
        };
        let picked = select_menu_entries(
            vec![
                mk("ReviewDB", "guild-context", "vc-rdb-guild-reviews", "View Reviews"),
                mk(
                    "ReviewDB",
                    "guild-header-popout",
                    "vc-rdb-guild-reviews",
                    "View Reviews",
                ),
                mk("ReviewDB", "guild-header-popout", "vc-rdb-alt-id", "view reviews"),
                mk("OtherPlugin", "guild-context", "vc-rdb-guild-reviews", "View Reviews"),
            ],
            "guild-context",
            MAX_INJECTED_ITEMS,
        );
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].owner, "ReviewDB");
        assert_eq!(picked[1].owner, "OtherPlugin");
    }

    #[test]
    fn localised_rows_classify_and_anchor_by_native_id() {
        let labels = vec![
            "Text kopieren".to_owned(),
            "Antworten".to_owned(),
            "Nachricht melden".to_owned(),
        ];
        let ids = vec!["copy-text".to_owned(), "reply".to_owned(), "report".to_owned()];
        assert_eq!(classify_menu(&labels, &ids), Some("message"));

        let localised_row = |id: &str, label: &str| {
            let mut entry = MenuEntry([0xff; ENTRY_LIMIT]);
            entry.0[0..8].copy_from_slice(&2u64.to_le_bytes());
            for (offset, text) in [(ITEM_LABEL_OFFSET, label), (ITEM_ID_OFFSET, id)] {
                let at = ITEM_OFFSET + offset;
                entry.0[at] = text.len() as u8;
                entry.0[at + 1..at + 1 + text.len()].copy_from_slice(text.as_bytes());
            }
            entry
        };
        let rows = vec![
            localised_row("reply", "Antworten"),
            localised_row("copy-text", "Text kopieren"),
            localised_row("copy-id", "Nachrichten-ID kopieren"),
            localised_row("", "Copy Text"),
        ];
        assert_eq!(find_entry_index_by_labels(&rows, &["Copy Text"], false), Some(1));
        assert_eq!(find_entry_index_by_labels(&rows, &["Copy Message ID"], false), Some(2));
        assert_eq!(find_entry_index_by_labels(&rows, &["Reply"], true), Some(0));
    }

    #[test]
    fn localised_user_and_channel_menus_classify_by_native_ids_only() {
        let classify = |labels: &[&str], ids: &[&str]| {
            super::classify_menu(
                &labels.iter().map(|label| (*label).to_owned()).collect::<Vec<_>>(),
                &ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
            )
        };

        assert_eq!(
            classify(
                &["Profil", "Nachricht", "Nickname ändern"],
                &["user-profile", "message-user", "change-identity"]
            ),
            Some("user-context")
        );
        assert_eq!(
            classify(
                &["Freund entfernen", "Profil", "Blockieren"],
                &["row-remove-friend", "user-profile", "block"]
            ),
            Some("user-context")
        );
        assert_eq!(classify(&[], &["user-profile", "message-user"]), Some("user-context"));
        assert_eq!(
            classify(&["Nutzer-ID kopieren"], &["devmode-copy-id-", "user-profile", "block"]),
            Some("user-context")
        );

        assert_eq!(
            classify(
                &["Kanal stummschalten", "Kanal bearbeiten", "Kanal-ID kopieren"],
                &["mute-channel", "edit-channel", "copy-id"]
            ),
            Some("channel-context")
        );
        assert_eq!(
            classify(&[], &["mute-channel", "unmute-channel"]),
            Some("channel-context")
        );
        assert_eq!(
            classify(&["Direktnachricht schließen"], &["close-dm"]),
            Some("channel-context")
        );

        assert_eq!(classify(&["Kanal-ID kopieren"], &["copy-id"]), None);
        assert_eq!(
            classify(
                &["Kanal-ID kopieren", "Kanal stummschalten"],
                &["copy-id", "mute-channel"]
            ),
            Some("channel-context")
        );
        assert_ne!(
            classify(
                &["Kanal-ID kopieren", "Kanal stummschalten"],
                &["copy-id", "mute-channel"]
            ),
            Some("user-context")
        );
        assert_ne!(
            classify(
                &["Nutzer-ID kopieren", "Profil", "Blockieren"],
                &["copy-id", "user-profile", "block"]
            ),
            Some("channel-context")
        );
        assert_eq!(
            classify(
                &["Nachricht löschen", "Link kopieren", "Nachrichten-ID kopieren"],
                &["delete", "copy-link", "copy-id"]
            ),
            Some("message")
        );
    }

    #[test]
    fn message_selection_rejects_missing_or_invalid_strings() {
        let text = String::from("selected 🦀");
        for (cap, len, expected) in [
            (text.capacity(), text.len(), Some("selected 🦀")),
            (usize::MAX, text.len(), None),
            (text.capacity(), 0, None),
            (text.capacity(), text.len() - 1, None),
            (text.capacity(), text.capacity() + 1, None),
            (16385, 16385, None),
        ] {
            let field = [cap, text.as_ptr() as usize, len];
            // SAFETY: the fixture keeps the String alive through the read.
            assert_eq!(
                unsafe { read_string(field.as_ptr().add(1), 16 * 1024) }.as_deref(),
                expected
            );
        }
    }

    #[test]
    fn only_the_matching_message_search_row_gets_the_selection_once() {
        let ctx = extensions::LiveUiContext {
            channel_id: 1,
            message_id: 2,
            ..Default::default()
        };
        for (target, channel, message, id, expected) in [
            ("message", 1, 2, "search-google", Some("selected")),
            ("channel-context", 1, 2, "search-google", None),
            ("message", 1, 3, "search-google", None),
            ("message", 3, 2, "search-google", None),
            ("message", 1, 2, "copy", None),
        ] {
            MESSAGE_SELECTION.set(Some((channel, message, "selected".into())));
            assert_eq!(take_selection(target, &ctx, &[row(id)]).as_deref(), expected);
            assert_eq!(take_selection("message", &ctx, &[row("search-google")]), None);
        }
    }

    #[test]
    fn locates_the_x86_menu_builders() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let builders = locate_builders(&image);
            let mut pins = Pins::open(&image, "context_menu");
            for (label, found) in &builders {
                let target = found.clone().unwrap_or_else(|err| panic!("{variable} {label}: {err}"));
                pins.address(&format!("builders.{label}"), target);
            }
            let message = builders[0].1.clone().unwrap();
            pins.pin("selection_offset", Offset(locate_selection(&image, message).unwrap()));
            let (grow_one, menu_item_new, entry_size) =
                locate_rows_x86(&image, message).unwrap_or_else(|err| panic!("{variable}: {err}"));
            pins.address("rows.grow_one", grow_one);
            pins.address("rows.menu_item_new", menu_item_new);
            for (i, callback) in locate_role_callbacks(&image, menu_item_new)
                .unwrap()
                .into_iter()
                .enumerate()
            {
                pins.address(&format!("role_callback.{i}"), callback);
            }
            pins.pin("rows.entry_size", Size(entry_size));
            let extend = locate_extend_x86(&image, message, entry_size)
                .ok()
                .map(|(extend, returns)| {
                    assert!(!returns.is_empty(), "{variable}: no extend call after the message menu");
                    extend
                });
            let from_entries = locate_from_entries(&image, builders[3].1.clone().unwrap(), entry_size)
                .unwrap_or_else(|err| panic!("{variable}: {err}"));
            pins.pin("rows.extend", extend.map(|at| Address(at - image.base)));
            pins.address("rows.from_entries", from_entries);
            for (label, target) in [("extend", extend), ("from_entries", Some(from_entries))] {
                if let Some(target) = target {
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, target, 2),
                        Ok(()),
                        "{variable} {label}"
                    );
                }
            }
            let guild = builders[4].1.clone().unwrap();
            let leyline = locate_leyline_x86(&image, guild, entry_size).ok();
            let guild_click = leyline.and(locate_guild_click_x86(&image).ok());
            let submenu_rows = leyline.and_then(|found| found.submenu_rows);
            for (label, target, arguments) in [
                ("guild", leyline.map(|_| guild), 5),
                ("guild_click", guild_click, 4),
                ("submenu_rows", submenu_rows, 5),
            ] {
                if let Some(target) = target {
                    assert_eq!(
                        crate::utils::arguments::forwards(&image, target, arguments),
                        Ok(()),
                        "{variable} {label}"
                    );
                }
            }
            pins.pin(
                "leyline.row_new",
                leyline.map(|found| Address(found.row_new - image.base)),
            );
            pins.pin("leyline.grow", leyline.map(|found| Address(found.grow - image.base)));
            pins.pin("leyline.row_size", leyline.map(|found| Size(found.size)));
            pins.pin("leyline.danger_offset", leyline.map(|found| Offset(found.danger)));
            pins.pin(
                "leyline.check_offset",
                leyline.and_then(|found| found.check).map(Offset),
            );
            pins.pin("leyline.guild_click", guild_click.map(|at| Address(at - image.base)));
            pins.pin(
                "leyline.submenu_flag_offset",
                leyline.and_then(|found| found.submenu_flag).map(Offset),
            );
            pins.pin("leyline.submenu_rows", submenu_rows.map(|at| Address(at - image.base)));
            let header = locate_header(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            for (label, target, arguments) in [("header rows", header.rows, 2), ("header click", header.click, 3)] {
                assert_eq!(
                    crate::utils::arguments::forwards(&image, target, arguments),
                    Ok(()),
                    "{variable} {label}"
                );
            }
            pins.address("header.rows", header.rows);
            pins.address("header.click", header.click);
            pins.address("header.reserve", header.reserve);
            pins.address("header.row_new", header.row_new);
            pins.pin("header.row_size", Size(header.size));
            pins.pin("header.icon_offset", Offset(header.icon));
        }
    }

    #[test]
    fn locates_the_text_area_menu() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let grow_one = if image.arm64 {
                locate(&image)
                    .unwrap_or_else(|err| panic!("{variable}: {err}"))
                    .grow_one
            } else {
                let message = locate_builders(&image)[0].1.clone().unwrap();
                locate_rows_x86(&image, message)
                    .unwrap_or_else(|err| panic!("{variable}: {err}"))
                    .0
            };
            let (site, menu) = locate_textarea(&image, grow_one).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "text_area_menu");
            pins.address("site", site);
            pins.address("menu", menu);
        }
    }

    #[test]
    fn locates_message_context_menu_hooks() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let found = locate(&image).expect("context_menu locator should resolve on macOS Mach-O");
        assert!(found.menu_from_entries > image.base, "{found:?}");
        assert!(
            found.chat_message_menu.is_some(),
            "chat_message_menu missing: {found:?}"
        );
        assert!(found.join_menu_groups > image.base, "{found:?}");
        assert!(found.grow_one > image.base, "{found:?}");
        assert!(found.menu_item_new > image.base, "{found:?}");
        assert_ne!(found.menu_from_entries, found.join_menu_groups);
        assert_ne!(found.menu_from_entries, found.grow_one);
        assert_ne!(found.menu_from_entries, found.menu_item_new);

        let [_, user, channel, gdm, guild] = locate_builders(&image)
            .map(|(label, found)| Some(found.unwrap_or_else(|err| panic!("{label} context menu capture: {err}"))));

        let mut pins = Pins::open(&image, "context_menu");
        pins.pin(
            "selection_offset",
            Offset(locate_selection(&image, found.chat_message_menu.unwrap()).unwrap()),
        );
        pins.address("rows.from_entries", found.menu_from_entries);
        let (extend, returns) = found.menu_extend.unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(returns.len(), 2, "right-click and `...` menus");
        assert_eq!(crate::utils::arguments::forwards(&image, extend, 2), Ok(()));
        pins.address("rows.extend", extend);
        pins.address("rows.join_menu_groups", found.join_menu_groups);
        pins.address("rows.grow_one", found.grow_one);
        pins.address("rows.menu_item_new", found.menu_item_new);
        for (i, callback) in locate_role_callbacks(&image, found.menu_item_new)
            .unwrap()
            .into_iter()
            .enumerate()
        {
            pins.address(&format!("role_callback.{i}"), callback);
        }
        pins.pin("rows.entry_size", Size(found.entry_size));
        for (label, target) in [
            ("message", found.chat_message_menu),
            ("guild", guild),
            ("channel", channel),
            ("gdm", gdm),
            ("user", user),
        ] {
            pins.pin(&format!("builders.{label}"), target.map(|at| Address(at - image.base)));
        }
        let header = locate_header(&image).unwrap_or_else(|err| panic!("{err}"));
        pins.address("header.rows", header.rows);
        pins.address("header.click", header.click);
        pins.address("header.reserve", header.reserve);
        pins.address("header.row_new", header.row_new);
        pins.pin("header.row_size", Size(header.size));
        pins.pin("header.icon_offset", Offset(header.icon));
    }
}
