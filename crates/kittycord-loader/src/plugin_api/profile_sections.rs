//! Live native User Profile Sections (`equicord.ui.profileSections`) injection hook.
//!
//! Locates Phoenix's user profile popout body (`"profile_upsell.profile_popout"`) and the
//! about section (`"bot-profile-links-text"`), zero hex byte patterns. When visible
//! `profile_section` entries are registered in `crate::plugin_api::extensions`, appends a compact
//! native Equicord section card containing clickable entries that dispatch
//! `equicord:extension-click`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use crate::components::gpui::{self, Div, Gpui};
use crate::utils::flow::{self, Value};
use crate::utils::image::{Chosen, Image, Survivors, choose};
use crate::utils::ops::{Mem, Op, Reg};

static POPOUT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static MODAL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CARD_USER: AtomicUsize = AtomicUsize::new(0);
static MEMBER_SINCE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SCOPE_USER: AtomicU64 = AtomicU64::new(0);
static MEMBER_SINCE_SHOWN: AtomicBool = AtomicBool::new(false);

const MAX_PROFILE_SECTIONS: usize = 8;
#[cfg(target_arch = "x86_64")]
const HOST_DIV_SIZE: usize = 0x88;
const BODY_ARGUMENTS: usize = 5;
const WINDOWS_ABOUT_ARGUMENTS: usize = 5;
const SYSV_ABOUT_ARGUMENTS: usize = 8;
const MAX_PROFILES: usize = 128;
const REFRESH_INTERVAL: Duration = Duration::from_millis(250);

struct Factory {
    owner: String,
    id: String,
    priority: f64,
}

struct Profile {
    request: u64,
    requested_at: Instant,
    pending: HashMap<String, u64>,
    nodes: HashMap<String, Json>,
}

struct Registry {
    factories: Vec<Factory>,
    profiles: HashMap<(u64, bool), Profile>,
    next_request: u64,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| {
    Mutex::new(Registry {
        factories: Vec::new(),
        profiles: HashMap::new(),
        next_request: 1,
    })
});

pub fn register(owner: &str, id: &str, priority: f64) {
    let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
    let factory = Factory {
        owner: owner.to_owned(),
        id: id.to_owned(),
        priority,
    };
    if let Some(existing) = registry.factories.iter_mut().find(|factory| factory.id == id) {
        *existing = factory;
    } else {
        registry.factories.push(factory);
    }
    registry.profiles.clear();
    drop(registry);
    gpui::redraw_workspace();
}

pub fn remove(id: &str) -> bool {
    remove_where(|factory| factory.id == id)
}

pub fn clear_owner(owner: &str) {
    remove_where(|factory| factory.owner == owner);
}

fn remove_where(matches: impl Fn(&Factory) -> bool) -> bool {
    let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
    let before = registry.factories.len();
    registry.factories.retain(|factory| !matches(factory));
    if registry.factories.len() == before {
        return false;
    }
    registry.profiles.clear();
    drop(registry);
    gpui::redraw_workspace();
    true
}

pub fn accept(owner: &str, payload: &Json) -> bool {
    let field = |key: &str| payload[key].as_str()?.parse::<u64>().ok();
    let (Some(user), Some(request), Some(id)) = (field("userId"), field("request"), payload["id"].as_str()) else {
        return false;
    };
    let side_bar = payload["isSideBar"].as_bool() == Some(true);
    let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
    if !registry
        .factories
        .iter()
        .any(|factory| factory.owner == owner && factory.id == id)
    {
        return false;
    }
    let Some(profile) = registry.profiles.get_mut(&(user, side_bar)) else {
        return false;
    };
    if profile.pending.get(id) != Some(&request) {
        return false;
    }
    profile.pending.remove(id);
    let node = &payload["node"];
    let changed = if node.is_object() {
        profile.nodes.insert(id.to_owned(), node.clone()).as_ref() != Some(node)
    } else {
        profile.nodes.remove(id).is_some()
    };
    drop(registry);
    if changed {
        gpui::redraw_workspace();
    }
    true
}

fn resolve(user: u64, side_bar: bool) -> Vec<(String, String, Json)> {
    let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
    if registry.factories.is_empty() || !crate::plugin_api::extensions::is_snowflake(user) {
        return Vec::new();
    }
    let key = (user, side_bar);
    let profile = registry.profiles.get(&key);
    let mut factories: Vec<_> = registry.factories.iter().collect();
    factories.sort_by(|a, b| b.priority.total_cmp(&a.priority));
    let sections = factories
        .into_iter()
        .filter_map(|factory| {
            let node = profile?.nodes.get(&factory.id)?.clone();
            Some((factory.owner.clone(), factory.id.clone(), node))
        })
        .collect();
    if profile.is_some_and(|profile| profile.requested_at.elapsed() < REFRESH_INTERVAL) {
        return sections;
    }

    let factories: Vec<_> = registry
        .factories
        .iter()
        .filter(|factory| profile.is_none_or(|profile| !profile.pending.contains_key(&factory.id)))
        .map(|factory| (factory.owner.clone(), factory.id.clone()))
        .collect();
    if factories.is_empty() {
        return sections;
    }

    let needs_profile = profile.is_none();
    let request = registry.next_request;
    registry.next_request += 1;
    if needs_profile
        && registry.profiles.len() == MAX_PROFILES
        && let Some(oldest) = registry
            .profiles
            .iter()
            .min_by_key(|(_, profile)| profile.request)
            .map(|(&key, _)| key)
    {
        registry.profiles.remove(&oldest);
    }
    let now = Instant::now();
    let profile = registry.profiles.entry(key).or_insert_with(|| Profile {
        request,
        requested_at: now,
        pending: HashMap::new(),
        nodes: HashMap::new(),
    });
    profile.request = request;
    profile.requested_at = now;
    profile
        .pending
        .extend(factories.iter().map(|(_, id)| (id.clone(), request)));
    drop(registry);

    let event = json!({
        "userId": user.to_string(),
        "isSideBar": side_bar,
        "request": request.to_string(),
        "factories": factories,
    });
    if !crate::bridge::try_dispatch_event("equicord:render-profile-sections", event) {
        let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(profile) = registry.profiles.get_mut(&key) {
            profile.pending.retain(|_, pending| *pending != request);
        }
    }
    sections
}

fn functions_referencing(image: &Image, needle: &[u8]) -> BTreeSet<usize> {
    image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileBodies {
    pub popout_any: usize,
    pub about_div: Option<usize>,
    pub card_user: usize,
}

fn function_using(image: &Image, needle: &[u8]) -> Result<usize, String> {
    let found: Vec<usize> = functions_referencing(image, needle).into_iter().collect();
    let [function] = found[..] else {
        return Err(format!(
            "{} not unique ({} matches)",
            String::from_utf8_lossy(needle),
            found.len()
        ));
    };
    Ok(function)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn hookable(image: &Image, bodies: &ProfileBodies) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    use crate::utils::arguments::{Abi, abi};

    let about_arguments = if abi(image) == Ok(Abi::Win64) {
        WINDOWS_ABOUT_ARGUMENTS
    } else {
        SYSV_ABOUT_ARGUMENTS
    };
    let about = bodies.about_div.map(|about| (about, "about section", about_arguments));
    for (target, what, count) in [(bodies.popout_any, "popout body", BODY_ARGUMENTS)]
        .into_iter()
        .chain(about)
    {
        // A body that reads fewer arguments than its detour forwards ignores the rest.
        match crate::utils::arguments::forwards(image, target, count) {
            Ok(()) | Err(crate::utils::arguments::Refusal::Fewer { .. }) => {}
            Err(refusal) => return Err(refusal.describe(&format!("profile_sections: {what}"))),
        }
    }
    Ok(())
}

pub fn locate_profile_bodies(image: &Image) -> Result<ProfileBodies, String> {
    let popout_any = function_using(image, b"profile_upsell.profile_popout")?;
    let connections = functions_referencing(image, b"prof-connections-section");
    let tabs = functions_referencing(image, b"profile-tabs");
    // Newer builds inline the about section into the profile tabs body, which has no hookable about Div.
    let about_div = match choose(
        functions_referencing(image, b"profile-bio-emoji"),
        Survivors::One,
        |function| {
            if !connections.contains(&function) {
                return Err(format!("{function:#x} has no connections section"));
            }
            if tabs.contains(&function) {
                return Err(format!("{function:#x} also builds the profile tabs"));
            }
            Ok(function)
        },
    ) {
        Chosen::One(function) => Some(function),
        Chosen::Refused { .. } | Chosen::NoCandidates => None,
        Chosen::Ambiguous(count) => return Err(format!("about section not unique ({count} matches)")),
    };
    let footer =
        function_using(image, b"prof-footer-view-full").or_else(|_| function_using(image, b"prof-view-full"))?;
    let (start, end) = image
        .function_bounds(footer)
        .ok_or_else(|| format!("no bounds for the card footer at {footer:#x}"))?;
    let mut loads = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        loads.push(match insn.op {
            Op::Load {
                dst,
                pair,
                mem: mem @ Mem { base: Some(base), .. },
                size: 8,
            } if dst.0 < Reg::SP.0 && !matches!(state.value(base), Value::Stack(_)) => {
                Some((base, mem.accessed(), dst, pair.is_some()))
            }
            _ => None,
        });
        ControlFlow::Continue(())
    });
    let mut offsets: Vec<usize> = loads
        .windows(3)
        .filter_map(|loads| match *loads {
            [Some((card, user, dst, false)), Some((tag, 0, _, true)), _] if tag == card && dst != card => Some(user),
            [
                Some((card, user, dst, false)),
                Some((tag, 0, _, false)),
                Some((id, 8, _, false)),
            ] if tag == card && id == card && dst != card => Some(user),
            _ => None,
        })
        .filter_map(|user| usize::try_from(user).ok().filter(|&user| user >= 0x100))
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    let [card_user] = offsets[..] else {
        return Err(format!("user id in the card not unique ({} matches)", offsets.len()));
    };
    Ok(ProfileBodies {
        popout_any,
        about_div,
        card_user,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberSince {
    pub modal: usize,
    pub dates: usize,
}

pub fn locate_member_since(image: &Image, card_body: usize) -> Result<MemberSince, String> {
    let modal = function_using(image, b"profile_upsell.profile_modal")?;
    let found: Vec<usize> = functions_referencing(image, b"member-since-discord-icon")
        .into_iter()
        .filter(|&dates| {
            let callers: BTreeSet<usize> = image
                .callers(dates)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .collect();
            callers.contains(&card_body) && callers.contains(&modal)
        })
        .collect();
    let [dates] = found[..] else {
        return Err(format!("member since dates not unique ({} matches)", found.len()));
    };
    let abi = crate::utils::arguments::abi(image).map_err(|refusal| refusal.describe("profile_sections"))?;
    let dates_arguments = match abi {
        crate::utils::arguments::Abi::Arm64 => 8,
        crate::utils::arguments::Abi::Win64 | crate::utils::arguments::Abi::SysV => 6,
    };
    for (target, what, count) in [(modal, "card modal", 8), (dates, "member since dates", dates_arguments)] {
        match crate::utils::arguments::forwards(image, target, count) {
            Ok(()) | Err(crate::utils::arguments::Refusal::Fewer { .. }) => {}
            Err(refusal) => return Err(refusal.describe(what)),
        }
    }
    Ok(MemberSince { modal, dates })
}

fn on_profile_section_click(arg: &'static str) {
    let mut parts = arg.splitn(3, '\x1f');
    let (Some(slot), Some(owner), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let ctx = crate::plugin_api::extensions::live_context();
    let mut payload = json!({
        "slot": slot,
        "owner": owner,
        "id": id,
    });
    if ctx.user_id != 0 {
        payload["userId"] = json!(ctx.user_id.to_string());
    }
    if ctx.channel_id != 0 {
        payload["channelId"] = json!(ctx.channel_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = json!(ctx.guild_id.to_string());
    }
    crate::bridge::dispatch_event("equicord:extension-click", payload);
}

fn short_label(entry: &crate::plugin_api::extensions::ExtensionEntry, max_chars: usize) -> String {
    let raw = entry.meta["title"]
        .as_str()
        .or_else(|| entry.meta["label"].as_str())
        .or_else(|| entry.meta["text"].as_str())
        .or_else(|| entry.meta["tooltip"].as_str())
        .unwrap_or(&entry.id)
        .trim();
    if raw.is_empty() {
        entry.id.clone()
    } else if raw.chars().count() > max_chars {
        let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        raw.to_owned()
    }
}

fn build_profile_sections_div(g: &Gpui, entries: &[crate::plugin_api::extensions::ExtensionEntry]) -> Option<Div> {
    if entries.is_empty() {
        return None;
    }
    let mut card = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.width(1.0);
        style.px::<4>(style.layout.padding, 8.0);
        style.px::<4>(style.layout.corner_radii, 8.0);
        style.px::<2>(style.layout.gap, 6.0);
        style.border();
        style.background([0.65, 0.08, 0.16, 0.45]);
    });
    let heading = g.text("KITTYCORD", 11.0, 700.0, [0.65, 0.12, 0.78, 1.0]);
    card = g.child(card, heading);

    // Lazily allocate `row` only when at least one button entry is rendered so we never
    // leak an unused host `Div` when all entries are custom `UiNode`s.
    let mut row: Option<Div> = None;
    for entry in entries.iter().take(MAX_PROFILE_SECTIONS) {
        if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
            let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
            let rendered = crate::components::settings::tabs::plugins::render_extension_node(
                g,
                "profile_section",
                owner,
                id,
                &entry.meta["node"],
            );
            card = g.child(card, rendered);
            continue;
        }
        let Ok(arg) = gpui::interned(&format!("profile_section\x1f{}\x1f{}", entry.owner, entry.id)) else {
            continue;
        };
        let mut r = row.take().unwrap_or_else(|| {
            g.style(g.flex(g.div()), |style| {
                style.width(1.0);
                style.put(style.layout.flex_wrap, 1u8);
                style.px::<2>(style.layout.gap, 6.0);
                style.put(style.layout.align_items, 4u8);
            })
        });
        let icon = g.valid_icon(&entry.meta);
        let has_label = entry.meta["title"]
            .as_str()
            .or_else(|| entry.meta["label"].as_str())
            .or_else(|| entry.meta["text"].as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let icon_only =
            entry.meta["iconOnly"].as_bool().unwrap_or(!has_label) && entry.meta["showLabel"].as_bool() != Some(true);
        if let (Some(icon_path), true) = (icon, icon_only) {
            let tooltip = &short_label(entry, 32);
            let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
            let btn = g.slot_icon_button(
                arg,
                tooltip,
                icon_path,
                28.0,
                18.0,
                6.0,
                color,
                hover,
                bg,
                on_profile_section_click,
            );
            r = g.child(r, btn);
        } else {
            let label = &short_label(entry, 24);
            let variant = Gpui::slot_button_variant(&entry.meta);
            r = g.button_for_icon(r, arg, label, variant, 0, icon, on_profile_section_click);
        }
        row = Some(r);
    }
    if let Some(r) = row {
        card = g.child(card, r);
    }
    Some(card)
}

fn entry_matches_profile_user(
    entry: &crate::plugin_api::extensions::ExtensionEntry,
    user_str: &str,
    guild_str: &str,
    ch_str: &str,
) -> bool {
    if entry.meta["hidden"].as_bool() == Some(true) || entry.meta["visible"].as_bool() == Some(false) {
        return false;
    }
    if let Some(aid) = entry.meta["authorId"].as_str().map(str::trim).filter(|s| !s.is_empty())
        && (user_str.is_empty() || aid != user_str)
    {
        return false;
    }
    crate::plugin_api::extensions::entry_matches_context(entry, "", ch_str, guild_str, user_str)
}

fn visible_profile_sections() -> Vec<crate::plugin_api::extensions::ExtensionEntry> {
    let all = crate::plugin_api::extensions::visible_for_slot("profile_section");
    if all.is_empty() {
        return all;
    }
    let ctx = crate::plugin_api::extensions::live_context();
    let user_str = if ctx.user_id != 0 {
        ctx.user_id.to_string()
    } else {
        String::new()
    };
    let guild_str = if ctx.guild_id != 0 {
        ctx.guild_id.to_string()
    } else {
        String::new()
    };
    let ch_str = if ctx.channel_id != 0 {
        ctx.channel_id.to_string()
    } else {
        String::new()
    };
    let mut seen = HashSet::new();
    all.into_iter()
        .filter(|e| entry_matches_profile_user(e, &user_str, &guild_str, &ch_str))
        .filter(|e| seen.insert((e.owner.clone(), e.id.clone())))
        .collect()
}

fn profile_sections_div(g: &Gpui, user_id: u64, side_bar: bool) -> Option<Div> {
    let sections = std::panic::catch_unwind(|| resolve(user_id, side_bar)).unwrap_or_default();
    let card = build_profile_sections_div(g, &visible_profile_sections());
    if sections.is_empty() {
        return card;
    }
    let mut column = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.width(1.0);
        style.px::<2>(style.layout.gap, 8.0);
    });
    for (owner, id, node) in &sections {
        let rendered =
            crate::components::settings::tabs::plugins::render_extension_node(g, "profile_section", owner, id, node);
        column = g.child(column, rendered);
    }
    if let Some(card) = card {
        column = g.child(column, card);
    }
    Some(column)
}

#[cfg(target_arch = "x86_64")]
extern "C" fn eq_profile_div_post(out: *mut u8, user_id: u64) {
    if crate::plugin_api::extensions::is_snowflake(user_id) {
        crate::plugin_api::extensions::record_profile_user(user_id);
    }
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    let g = Gpui;
    let Some(section) = build_profile_sections_div(&g, &visible_profile_sections()) else {
        return;
    };
    let mut orig_slot = core::mem::MaybeUninit::<Div>::zeroed();
    // SAFETY: `out` holds the initialized 0x88-byte host `Div` returned by Phoenix's profile
    // popout body. Copying exactly `HOST_DIV_SIZE` bytes avoids reading/writing past the sret slot.
    let orig = unsafe {
        core::ptr::copy_nonoverlapping(out, orig_slot.as_mut_ptr().cast::<u8>(), HOST_DIV_SIZE);
        orig_slot.assume_init()
    };
    let updated = core::mem::ManuallyDrop::new(g.child(orig, section));
    // SAFETY: writes exactly the 0x88-byte moved `Div` back into the caller's sret buffer.
    unsafe {
        core::ptr::copy_nonoverlapping((&*updated as *const Div).cast::<u8>(), out, HOST_DIV_SIZE);
    }
}

extern "C" fn eq_profile_popout_post(out: *mut [u64; 4], user_id: u64) {
    if MEMBER_SINCE_SHOWN.swap(false, Ordering::Relaxed) {
        return;
    }
    let factories = MEMBER_SINCE_TRAMP.load(Ordering::Relaxed) == 0;
    eq_profile_any_post(out, user_id, false, factories);
}

extern "C" fn eq_member_since_post(out: *mut [u64; 4]) {
    let user_id = SCOPE_USER.load(Ordering::Relaxed);
    if user_id == 0 {
        return;
    }
    MEMBER_SINCE_SHOWN.store(true, Ordering::Relaxed);
    eq_profile_any_post(out, user_id, false, true);
}

extern "C" fn eq_profile_any_post(out: *mut [u64; 4], user_id: u64, side_bar: bool, factories: bool) {
    if crate::plugin_api::extensions::is_snowflake(user_id) {
        crate::plugin_api::extensions::record_profile_user(user_id);
    }
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: `out` holds the initialized 32-byte `AnyElement` (or `Option<AnyElement>`) from modal body.
    let orig = unsafe { *out };
    if orig[0] == 0 {
        return;
    }
    let g = Gpui;
    let section = if factories {
        profile_sections_div(&g, user_id, side_bar)
    } else {
        build_profile_sections_div(&g, &visible_profile_sections())
    };
    let Some(section) = section else {
        return;
    };
    let outer = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.width(1.0);
        style.px::<2>(style.layout.gap, 8.0);
    });
    let outer = g.push_any(outer, orig);
    let outer = g.child(outer, section);
    // SAFETY: `orig` was moved into `outer`; `into_any` writes the replacement `AnyElement` into `out`.
    g.into_any(outer, out.cast());
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_profile_popout_entry();
    fn eq_profile_modal_entry();
    fn eq_member_since_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_profile_popout_entry",
    ".p2align 2",
    "_eq_profile_popout_entry:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    mov x19, x8",
    "    mov x20, #0",
    "    cbz x0, 1f",
    "    cmp x0, #0x10000",
    "    b.lo 1f",
    "    adrp x9, {card_user}@PAGE",
    "    ldr x9, [x9, {card_user}@PAGEOFF]",
    "    ldr x20, [x0, x9]",
    "1:",
    "    adrp x9, {shown}@PAGE",
    "    strb wzr, [x9, {shown}@PAGEOFF]",
    "    adrp x9, {scope}@PAGE",
    "    str x20, [x9, {scope}@PAGEOFF]",
    "    adrp x16, {pop_tramp}@PAGE",
    "    ldr x16, [x16, {pop_tramp}@PAGEOFF]",
    "    blr x16",
    "    adrp x9, {scope}@PAGE",
    "    str xzr, [x9, {scope}@PAGEOFF]",
    "    mov x0, x19",
    "    mov x1, x20",
    "    bl {pop_post}",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    ".globl _eq_profile_modal_entry",
    ".p2align 2",
    "_eq_profile_modal_entry:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    mov x19, x8",
    "    mov x20, #0",
    "    cbz x0, 2f",
    "    cmp x0, #0x10000",
    "    b.lo 2f",
    "    adrp x9, {card_user}@PAGE",
    "    ldr x9, [x9, {card_user}@PAGEOFF]",
    "    ldr x20, [x0, x9]",
    "2:",
    "    adrp x16, {mod_tramp}@PAGE",
    "    ldr x16, [x16, {mod_tramp}@PAGEOFF]",
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov w2, #0",
    "    mov w3, #0",
    "    bl {mod_post}",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    ".globl _eq_member_since_entry",
    ".p2align 2",
    "_eq_member_since_entry:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    str x19, [sp, #16]",
    "    mov x19, x8",
    "    adrp x16, {dates_tramp}@PAGE",
    "    ldr x16, [x16, {dates_tramp}@PAGEOFF]",
    "    blr x16",
    "    mov x0, x19",
    "    bl {dates_post}",
    "    ldr x19, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    pop_tramp = sym POPOUT_TRAMP,
    pop_post = sym eq_profile_popout_post,
    mod_tramp = sym MODAL_TRAMP,
    mod_post = sym eq_profile_any_post,
    dates_tramp = sym MEMBER_SINCE_TRAMP,
    dates_post = sym eq_member_since_post,
    card_user = sym CARD_USER,
    scope = sym SCOPE_USER,
    shown = sym MEMBER_SINCE_SHOWN,
);

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let hooks = match locate_profile_bodies(image) {
        Ok(h) => h,
        Err(err) => return format!("profile_sections: {err}"),
    };
    CARD_USER.store(hooks.card_user, Ordering::Relaxed);
    // SAFETY: both targets have zero stack arguments and standard `x8` sret return slots.
    let pop_hook = match unsafe {
        Hook::install(
            hooks.popout_any,
            eq_profile_popout_entry as *const () as usize,
            &POPOUT_TRAMP,
        )
    } {
        Ok(h) => h,
        Err(err) => return format!("profile_sections: popout hook failed: {err}"),
    };
    let about = match hooks.about_div {
        Some(about_div) => {
            // SAFETY: like the popout, the about section has no stack arguments and an `x8` sret.
            match unsafe { Hook::install(about_div, eq_profile_modal_entry as *const () as usize, &MODAL_TRAMP) } {
                Ok(mod_hook) => std::mem::forget(mod_hook),
                Err(err) => return format!("profile_sections: modal hook failed: {err}"),
            }
            format!("{:#x}", about_div - image.base)
        }
        None => "none".to_owned(),
    };
    std::mem::forget(pop_hook);
    let member_since = match locate_member_since(image, hooks.popout_any) {
        // SAFETY: the dates builder reads no stack argument, and its entry keeps x0 to x8.
        Ok(found) => match unsafe {
            Hook::install(
                found.dates,
                eq_member_since_entry as *const () as usize,
                &MEMBER_SINCE_TRAMP,
            )
        } {
            Ok(hook) => {
                std::mem::forget(hook);
                format!("member since at {:#x}", found.dates - image.base)
            }
            Err(err) => {
                MEMBER_SINCE_TRAMP.store(0, Ordering::Relaxed);
                format!("no member since: {err}")
            }
        },
        Err(err) => format!("no member since: {err}"),
    };
    format!(
        "profile_sections: hooked popout at {:#x}, about section at {about} and {member_since}, user at card {:#x}",
        hooks.popout_any - image.base,
        hooks.card_user
    )
}

#[cfg(target_arch = "x86_64")]
type Body = extern "C-unwind" fn(*mut u8, usize, usize, usize, usize) -> *mut u8;

#[cfg(target_arch = "x86_64")]
fn card_user(card: usize) -> u64 {
    match CARD_USER.load(Ordering::Relaxed) {
        // SAFETY: `card` is the card Phoenix is rendering, and the offset was located in its footer.
        offset if offset != 0 && card >= 0x10000 => unsafe { ((card + offset) as *const u64).read_unaligned() },
        _ => 0,
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn popout_detour(out: *mut u8, card: usize, a: usize, b: usize, cx: usize) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: Body = unsafe { core::mem::transmute(POPOUT_TRAMP.load(Ordering::Acquire)) };
    let user = card_user(card);
    MEMBER_SINCE_SHOWN.store(false, Ordering::Relaxed);
    SCOPE_USER.store(user, Ordering::Relaxed);
    let result = original(out, card, a, b, cx);
    SCOPE_USER.store(0, Ordering::Relaxed);
    eq_profile_popout_post(out.cast(), user);
    result
}

#[cfg(target_arch = "x86_64")]
type Dates = extern "C-unwind" fn(*mut u8, usize, usize, usize, usize, usize) -> *mut u8;

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn member_since_detour(out: *mut u8, a: usize, b: usize, c: usize, d: usize, e: usize) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: Dates = unsafe { core::mem::transmute(MEMBER_SINCE_TRAMP.load(Ordering::Acquire)) };
    let result = original(out, a, b, c, d, e);
    eq_member_since_post(out.cast());
    result
}

#[cfg(all(target_arch = "x86_64", windows))]
extern "C-unwind" fn about_detour(out: *mut u8, card: usize, a: usize, b: usize, cx: usize) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: Body = unsafe { core::mem::transmute(MODAL_TRAMP.load(Ordering::Acquire)) };
    let result = original(out, card, a, b, cx);
    eq_profile_div_post(out, card_user(card));
    result
}

#[cfg(all(target_arch = "x86_64", not(windows)))]
type About = extern "C-unwind" fn(*mut u8, usize, usize, usize, usize, usize, usize, usize) -> *mut u8;

#[cfg(all(target_arch = "x86_64", not(windows)))]
#[allow(clippy::too_many_arguments)]
extern "C-unwind" fn about_detour(
    out: *mut u8,
    card: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: About = unsafe { core::mem::transmute(MODAL_TRAMP.load(Ordering::Acquire)) };
    let result = original(out, card, a, b, c, d, e, f);
    eq_profile_div_post(out, card_user(card));
    result
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let bodies = match locate_profile_bodies(image) {
        Ok(bodies) => bodies,
        Err(err) => return format!("profile_sections: {err}"),
    };
    if let Err(refusal) = hookable(image, &bodies) {
        return refusal;
    }
    CARD_USER.store(bodies.card_user, Ordering::Relaxed);
    // SAFETY: every target starts a builder found by its strings, returns its element in the sret it takes
    // first, and its detour forwards every argument the check counted.
    let mut targets = vec![(bodies.popout_any, popout_detour as *const () as usize, &POPOUT_TRAMP)];
    targets.extend(
        bodies
            .about_div
            .map(|about_div| (about_div, about_detour as *const () as usize, &MODAL_TRAMP)),
    );
    let member_since = locate_member_since(image, bodies.popout_any);
    if let Ok(found) = member_since {
        targets.push((
            found.dates,
            member_since_detour as *const () as usize,
            &MEMBER_SINCE_TRAMP,
        ));
    }
    match unsafe { Hook::install_all(&targets) } {
        Ok(()) => format!(
            "profile_sections: hooked popout at {:#x}, about section at {} and {}, user at card {:#x}",
            bodies.popout_any - image.base,
            bodies
                .about_div
                .map_or("none".to_owned(), |about_div| format!("{:#x}", about_div - image.base)),
            member_since.map_or_else(
                |err| format!("no member since: {err}"),
                |found| format!("member since at {:#x}", found.dates - image.base)
            ),
            bodies.card_user
        ),
        Err((target, err)) => {
            MEMBER_SINCE_TRAMP.store(0, Ordering::Relaxed);
            format!("profile_sections: hook at {target:#x} failed: {err}")
        }
    }
}

#[cfg(test)]
pub(crate) fn test_age_sections(user: u64, side_bar: bool, age: Duration) {
    let mut registry = REGISTRY.lock().unwrap_or_else(|error| error.into_inner());
    registry.profiles.get_mut(&(user, side_bar)).unwrap().requested_at -= age;
}

#[cfg(test)]
pub(crate) fn test_sections(user: u64, side_bar: bool) -> Vec<(String, String, Json)> {
    resolve(user, side_bar)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_profile_sections_hooks() {
        let Some((_mem, image)) = load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let bodies = locate_profile_bodies(&image).expect("profile_sections hooks");
        let mut pins = Pins::open(&image, "profile_sections");
        pins.address("popout_any", bodies.popout_any);
        pins.pin("about_div", bodies.about_div.map(|at| Address(at - image.base)));
        pins.pin("card_user_offset", Offset(bodies.card_user));
    }

    #[test]
    fn locates_the_x86_profile_bodies_and_the_card_user() {
        for (variable, about_arguments) in [("KITTYCORD_TEST_PE", 5), ("KITTYCORD_TEST_ELF", 8)] {
            let Some((_mem, image)) = load(variable) else {
                continue;
            };
            let bodies = locate_profile_bodies(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "profile_sections");
            pins.address("popout_any", bodies.popout_any);
            pins.pin("about_div", bodies.about_div.map(|at| Address(at - image.base)));
            pins.pin("card_user_offset", Offset(bodies.card_user));
            assert_eq!(crate::utils::arguments::forwards(&image, bodies.popout_any, 5), Ok(()));
            let Some(about_div) = bodies.about_div else {
                continue;
            };
            let about = crate::utils::arguments::forwards(&image, about_div, about_arguments);
            assert!(
                matches!(about, Ok(()) | Err(crate::utils::arguments::Refusal::Fewer { .. })),
                "{variable}: {about:?}"
            );
        }
    }

    #[test]
    fn locates_the_member_since_dates_the_card_body_and_modal_share() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_mem, image)) = load(variable) else {
                continue;
            };
            let bodies = locate_profile_bodies(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let found = locate_member_since(&image, bodies.popout_any).ok();
            let mut pins = Pins::open(&image, "profile_sections_member_since");
            pins.pin("modal", found.map(|found| Address(found.modal - image.base)));
            pins.pin("dates", found.map(|found| Address(found.dates - image.base)));
            if let Some(found) = found
                && !image.arm64
            {
                assert_eq!(
                    crate::utils::arguments::forwards(&image, found.modal, 8),
                    Ok(()),
                    "{variable}"
                );
            }
        }
    }
}
