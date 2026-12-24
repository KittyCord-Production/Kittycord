use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::locate::{box_pool_click_field, box_pool_make_mut, functions_referencing};
use crate::api::gateway::GatewayOp;
use crate::api::settings_model;
use crate::components::gpui::{self, Div, Gpui, MODAL_SIZE_SM, Places, open_custom_view_modal, redraw_view};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::leaked_text;

const MESSAGE_TYPES: [&[u8]; 2] = [
    b"discord_desktop_profile_view::roles::RolesMsg",
    b"discord_desktop_channel_members_view::dom_list::Msg",
];
const MAX_VISIBLE_MEMBERS: usize = 20;
const CACHE_TTL: Duration = Duration::from_secs(60);

static PILL_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static ROW_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ADAPTER_TRAMPS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static LISTENER_TRAMPS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static CLICK: OnceLock<Click> = OnceLock::new();
static MEMBER_IDS: Mutex<Option<MemberIds>> = Mutex::new(None);
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

type MemberIds = HashMap<(u64, u64), (Instant, Vec<u64>)>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub pill: usize,
    pub row: usize,
    pub adapters: [usize; 2],
    pub listeners: [usize; 2],
    pub click: Click,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    pub make_mut: usize,
    pub field: usize,
}

struct Shown {
    guild: u64,
    role: u64,
    name: String,
    color: [f32; 4],
    members: Option<Vec<(u64, String, &'static str)>>,
    count: String,
    more: Option<String>,
}

#[repr(C)]
pub(super) struct TypeId(u64, u64);

#[cfg(target_arch = "aarch64")]
type TypeIdOf = extern "C" fn(*const u8) -> TypeId;
#[cfg(not(target_arch = "aarch64"))]
type TypeIdOf = unsafe extern "C" fn(*mut TypeId, *const u8) -> *mut TypeId;

#[repr(C)]
pub(super) struct AnyVtable {
    pub drop: unsafe extern "C" fn(*mut u8),
    pub size: usize,
    pub align: usize,
    pub type_id: TypeIdOf,
}

#[cfg(target_arch = "aarch64")]
pub(super) extern "C" fn type_id<const NAME: u64>(_: *const u8) -> TypeId {
    TypeId(0x4571_7569_636f_7264, NAME)
}

// Rust returns a TypeId through a hidden pointer, and the SysV C ABI would return it in registers.
#[cfg(not(target_arch = "aarch64"))]
pub(super) unsafe extern "C" fn type_id<const NAME: u64>(out: *mut TypeId, _: *const u8) -> *mut TypeId {
    // SAFETY: the caller hands over room for the TypeId.
    unsafe { out.write(TypeId(0x4571_7569_636f_7264, NAME)) };
    out
}

unsafe extern "C" fn drop_message(_: *mut u8) {}

static MESSAGE: AnyVtable = AnyVtable {
    drop: drop_message,
    size: 16,
    align: 8,
    type_id: type_id::<0x436c_6963_6b52_6f6c>,
};

unsafe extern "C" fn drop_decoration(click: *mut u8) {
    // SAFETY: a decoration's Rc holds the text `make_decoration_clickable` leaked, and Phoenix drops it once.
    unsafe { leaked_text::free(click.cast::<[usize; 2]>().read()) }
}

static DECORATION: AnyVtable = AnyVtable {
    drop: drop_decoration,
    type_id: type_id::<0x4d65_6d62_6572_4465>,
    ..MESSAGE
};

fn unique(found: BTreeSet<usize>, what: &str) -> Result<usize, String> {
    match found.iter().copied().collect::<Vec<_>>()[..] {
        [one] => Ok(one),
        _ => Err(format!("ClickableRoles: {what} not unique ({} matches)", found.len())),
    }
}

fn locate_click(image: &Image) -> Result<Click, String> {
    let (make_mut, callers) = box_pool_make_mut(image).ok_or("ClickableRoles: no box_pool.rs make_mut")?;
    let field = box_pool_click_field(image, make_mut, &callers)
        .map_err(|counted| format!("ClickableRoles: click field unclear {counted:x?}"))?;
    Ok(Click { make_mut, field })
}

// The closures of one vtable that take a member list message in a row, past the adapter.
fn locate_listeners(image: &Image) -> Result<[usize; 2], String> {
    let downcast = unique(functions_referencing(image, MESSAGE_TYPES[1]), "message downcast")?;
    let callers: BTreeSet<usize> = image
        .callers(downcast)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|&caller| image.callers(caller).is_empty())
        .collect();
    let mut slots: Vec<usize> = callers.iter().flat_map(|&caller| image.pointer_refs(caller)).collect();
    slots.sort_unstable();
    match callers.into_iter().collect::<Vec<_>>()[..] {
        [first, second] if slots.len() == 3 && slots[2] - slots[0] == 16 => Ok([first, second]),
        ref found => Err(format!(
            "ClickableRoles: message listeners not one pair ({} functions, {} slots)",
            found.len(),
            slots.len()
        )),
    }
}

fn locate_adapter(image: &Image, message: &[u8]) -> Result<usize, String> {
    let downcast = unique(functions_referencing(image, message), "message downcast")?;
    let callers: BTreeSet<usize> = image
        .callers(downcast)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    unique(
        callers
            .iter()
            .copied()
            .filter(|&caller| {
                let mut reached = vec![caller];
                for _ in 0..3 {
                    reached = reached
                        .into_iter()
                        .flat_map(|at| image.callees(at, Callees::DIRECT_AND_SLOT_CALLS))
                        .collect();
                }
                callers.iter().any(|other| *other != caller && reached.contains(other))
            })
            .collect(),
        "message adapter",
    )
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    Ok(Targets {
        pill: unique(functions_referencing(image, b"\rprofile-role-\xc0"), "role pill")?,
        row: unique(functions_referencing(image, b"member-group-host"), "member list row")?,
        adapters: [
            locate_adapter(image, MESSAGE_TYPES[0])?,
            locate_adapter(image, MESSAGE_TYPES[1])?,
        ],
        listeners: locate_listeners(image)?,
        click: locate_click(image)?,
    })
}

pub fn make_decoration_clickable(node: &mut usize, click: &str) {
    make_clickable(node, &DECORATION, || leaked_text::leak(click));
}

fn make_clickable(node: &mut usize, message: &'static AnyVtable, words: impl FnOnce() -> [usize; 2]) {
    let Some(click) = CLICK.get() else { return };
    // SAFETY: make_mut is leyline's `Rc::make_mut` for an element and returns the element, and the click message is
    // an `Option<Rc<dyn Any>>` at `field`. Phoenix frees the Rc `fill` puts there with the allocator it is given.
    let field = unsafe {
        let make_mut: extern "C" fn(*mut usize) -> *mut u8 = std::mem::transmute(click.make_mut);
        &mut *make_mut(node).add(click.field).cast::<[usize; 2]>()
    };
    // SAFETY: Phoenix's allocator returns 32 bytes aligned to 8 or null, and `message` takes two words of data.
    unsafe { fill(field, message, || gpui::allocate(8, 32), words) };
}

/// Put a new `Rc<dyn Any>` holding the two words `words` gives into an empty click `field`.
///
/// # Safety
/// `allocate` returns null or 32 writable bytes aligned to 8 that whoever drops the field frees with the same
/// allocator, and `message` is the vtable of a value made of exactly those two words.
unsafe fn fill(
    field: &mut [usize; 2],
    message: &'static AnyVtable,
    allocate: impl FnOnce() -> *mut u8,
    words: impl FnOnce() -> [usize; 2],
) {
    if field[0] != 0 {
        return;
    }
    let rc = allocate().cast::<[usize; 4]>();
    if rc.is_null() {
        return;
    }
    let [first, second] = words();
    // SAFETY: the caller promises `allocate` gave 32 bytes aligned to 8, which become `Rc<dyn Any>` with two words.
    unsafe { rc.write([1, 1, first, second]) };
    *field = [rc as usize, message as *const AnyVtable as usize];
}

extern "C-unwind" fn pill_detour(a: usize, b: usize, role: *const u64, d: usize, e: usize, f: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, *const u64, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(PILL_TRAMP.load(Ordering::Acquire)) };
    let mut node = original(a, b, role, d, e, f);
    if settings_model::get_or("plugins.ClickableRoles.enabled", false) && node != 0 && !role.is_null() {
        let guild = crate::plugin_api::extensions::live_context().guild_id;
        // SAFETY: the pill builder formats "role-{}" from the role it borrows, whose id comes first.
        let role = unsafe { role.read() };
        if crate::plugin_api::extensions::is_snowflake(guild) && crate::plugin_api::extensions::is_snowflake(role) {
            make_clickable(&mut node, &MESSAGE, || [guild as usize, role as usize]);
        }
    }
    node
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn row_detour(out: *mut usize, scale: f32, captures: *const *const u8) -> *mut usize {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut usize, f32, *const *const u8) -> *mut usize =
        unsafe { std::mem::transmute(ROW_TRAMP.load(Ordering::Acquire)) };
    let ret = original(out, scale, captures);
    if !settings_model::get_or("plugins.ClickableRoles.enabled", false) || out.is_null() || captures.is_null() {
        return ret;
    }
    // SAFETY: the captures start with `&MemberRow`, whose first byte is 0 for a group header that
    // keeps its group id `&str` at +0x58, and the row's element is the first field of `out`.
    unsafe {
        let row = captures.read();
        if row.is_null() || row.read() != 0 {
            return ret;
        }
        let (ptr, len) = (
            row.add(0x58).cast::<*const u8>().read(),
            row.add(0x60).cast::<usize>().read(),
        );
        if ptr.is_null() || len > 20 {
            return ret;
        }
        let Some(role) = std::str::from_utf8(std::slice::from_raw_parts(ptr, len))
            .ok()
            .and_then(|id| id.parse::<u64>().ok())
        else {
            return ret;
        };
        let guild = crate::plugin_api::extensions::live_context().guild_id;
        if crate::plugin_api::extensions::is_snowflake(guild) && *out != 0 {
            make_clickable(&mut *out, &MESSAGE, || [guild as usize, role as usize]);
        }
    }
    ret
}

// Phoenix panics on a message that is not its own, so every place that reads one asks here first.
fn takes(message: *const [usize; 2]) -> bool {
    // SAFETY: the callers are handed `&Rc<dyn Any>`, and an Rc of ours holds two words.
    let ours = |vtable: &'static AnyVtable| unsafe {
        ((*message)[1] == vtable as *const AnyVtable as usize).then(|| {
            let data = ((*message)[0] as *const u64).add(2);
            (data.read(), data.add(1).read())
        })
    };
    if let Some((guild, role)) = ours(&MESSAGE) {
        open(guild, role);
        return true;
    }
    let Some((click, len)) = ours(&DECORATION) else {
        return false;
    };
    // SAFETY: both come from the string `make_decoration_clickable` leaked, which lives until Phoenix drops the Rc
    // that hands it here.
    let click = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(click as *const u8, len as usize)) };
    crate::plugin_api::member_list_decorators::clicked(click);
    true
}

macro_rules! adapter_detour {
    ($name:ident, $slot:expr) => {
        extern "C-unwind" fn $name(window: usize, app: *mut c_void, handler: usize, message: *const [usize; 2]) {
            if takes(message) {
                return;
            }
            // SAFETY: set before the entry is patched.
            let original: extern "C-unwind" fn(usize, *mut c_void, usize, *const [usize; 2]) =
                unsafe { std::mem::transmute(ADAPTER_TRAMPS[$slot].load(Ordering::Acquire)) };
            original(window, app, handler, message)
        }
    };
}
adapter_detour!(roles_adapter_detour, 0);
adapter_detour!(members_adapter_detour, 1);

macro_rules! listener_detour {
    ($name:ident, $slot:expr) => {
        extern "C-unwind" fn $name(listener: usize, message: *const [usize; 2], window: usize, app: usize) {
            if takes(message) {
                return;
            }
            // SAFETY: set before the entry is patched.
            let original: extern "C-unwind" fn(usize, *const [usize; 2], usize, usize) =
                unsafe { std::mem::transmute(LISTENER_TRAMPS[$slot].load(Ordering::Acquire)) };
            original(listener, message, window, app)
        }
    };
}
listener_detour!(first_listener_detour, 0);
listener_detour!(second_listener_detour, 1);

fn user_name(id: u64) -> Option<String> {
    let user = crate::api::state::query("user", &id.to_string(), "");
    user["global_name"]
        .as_str()
        .or_else(|| user["globalName"].as_str())
        .or_else(|| user["username"].as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn member_button_id(index: usize) -> Option<&'static str> {
    static IDS: Places<MAX_VISIBLE_MEMBERS> = Places::new();
    IDS.get(index, || format!("clickable-roles-{index}"))
}

fn show_members(guild: u64, role: u64, ids: &[u64]) {
    let visible = &ids[..ids.len().min(MAX_VISIBLE_MEMBERS)];
    let missing: Vec<String> = visible
        .iter()
        .filter(|id| user_name(**id).is_none())
        .map(u64::to_string)
        .collect();
    if !missing.is_empty() {
        let _ = crate::api::gateway::enqueue_send(
            GatewayOp::RequestGuildMembers as u8,
            &json!({ "guild_id": guild.to_string(), "user_ids": missing, "presences": false }),
        );
    }
    let members = visible
        .iter()
        .enumerate()
        .filter_map(|(index, &id)| Some((id, user_name(id)?, member_button_id(index)?)))
        .collect();
    if let Some(shown) = SHOWN
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .as_mut()
        .filter(|shown| shown.guild == guild && shown.role == role)
    {
        shown.members = Some(members);
        shown.count = ids.len().to_string();
        shown.more = (ids.len() > MAX_VISIBLE_MEMBERS).then(|| format!("and {} more", ids.len() - MAX_VISIBLE_MEMBERS));
    }
    let _ = redraw_view();
}

fn members_loaded(guild: u64, role: u64, ids: Vec<u64>) {
    show_members(guild, role, &ids);
    if ids.iter().take(MAX_VISIBLE_MEMBERS).any(|id| user_name(*id).is_none()) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            show_members(guild, role, &ids);
        });
    }
}

fn open(guild: u64, role: u64) {
    let found = crate::api::state::query("guild", &guild.to_string(), "");
    let info = found["roles"]
        .as_array()
        .and_then(|roles| {
            roles
                .iter()
                .find(|r| r["id"].as_str() == Some(role.to_string().as_str()))
        })
        .cloned()
        .unwrap_or(Value::Null);
    let name = info["name"].as_str().unwrap_or("Unknown Role").to_owned();
    let color = info["color"]
        .as_u64()
        .filter(|&c| c != 0)
        .map_or([0.65, 0.05, 0.65, 0.24], |rgb| {
            let [r, g, b] = [16, 8, 0].map(|shift| ((rgb >> shift) & 0xff) as f32 / 255.0);
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let (d, l) = (max - min, (max + min) / 2.0);
            if d == 0.0 {
                return [0.0, 0.0, l, 1.0];
            }
            let s = if l > 0.5 {
                d / (2.0 - max - min)
            } else {
                d / (max + min)
            };
            let h = if max == r {
                (g - b) / d + if g < b { 6.0 } else { 0.0 }
            } else if max == g {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            [h / 6.0, s, l, 1.0]
        });
    *SHOWN.lock().unwrap_or_else(|err| err.into_inner()) = Some(Shown {
        guild,
        role,
        name: name.clone(),
        color,
        members: None,
        count: String::new(),
        more: None,
    });
    open_custom_view_modal(name, MODAL_SIZE_SM, render);
    let cached = MEMBER_IDS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get_or_insert_default()
        .get(&(guild, role))
        .filter(|(at, _)| at.elapsed() < CACHE_TTL)
        .map(|(_, ids)| ids.clone());
    if let Some(ids) = cached {
        return members_loaded(guild, role, ids);
    }
    let request = json!({ "method": "GET", "path": format!("/guilds/{guild}/roles/{role}/member-ids") });
    crate::api::rest::send(&request.to_string(), move |response| {
        let ids: Option<Vec<u64>> = response
            .ok()
            .filter(|r| r.status == 200)
            .and_then(|r| serde_json::from_str::<Vec<Value>>(&r.text).ok())
            .map(|ids| ids.iter().filter_map(|id| id.as_str()?.parse().ok()).collect());
        let ids = match ids {
            Some(ids) => {
                MEMBER_IDS
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .get_or_insert_default()
                    .insert((guild, role), (Instant::now(), ids.clone()));
                ids
            }
            None => crate::api::state::query("guild", &guild.to_string(), "")["members"]
                .as_array()
                .map(|members| {
                    members
                        .iter()
                        .filter(|m| {
                            m["roles"]
                                .as_array()
                                .is_some_and(|r| r.iter().any(|r| r.as_str() == Some(role.to_string().as_str())))
                        })
                        .filter_map(|m| m["user"]["id"].as_str()?.parse().ok())
                        .collect()
                })
                .unwrap_or_default(),
        };
        members_loaded(guild, role, ids);
    });
}

fn render(g: &Gpui, _: &str) -> Div {
    const TEXT: [f32; 4] = [0.0, 0.0, 0.96, 1.0];
    const MUTED: [f32; 4] = [0.63, 0.06, 0.65, 1.0];
    let row = |gap: f32| {
        g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, gap);
            style.put(style.layout.align_items, 4u8);
        })
    };
    let shown = SHOWN.lock().unwrap_or_else(|err| err.into_inner());
    let Some(shown) = shown.as_ref() else {
        return g.stack(8.0);
    };
    let dot = g.style(g.div(), |style| {
        style.px::<2>(style.layout.size, 12.0);
        style.px::<4>(style.layout.corner_radii, 6.0);
        style.flex_shrink(0.0);
        style.background(shown.color);
    });
    let header = g.child(
        g.child(g.child(row(6.0), dot), g.text(&shown.name, 14.0, 600.0, TEXT)),
        g.text(&shown.count, 12.0, 0.0, MUTED),
    );
    let mut body = g.child(g.stack(8.0), header);
    match &shown.members {
        None => body = g.child(body, g.text("Loading members...", 14.0, 0.0, MUTED)),
        Some(members) if members.is_empty() => body = g.child(body, g.text("No members found.", 14.0, 0.0, MUTED)),
        Some(members) => {
            for (id, name, key) in members {
                let (id, name, key) = (*id, name.as_str(), *key);
                let avatar = g.native_avatar(id, name, 2).map(|avatar| {
                    let button = g.profile_button(|| g.div(), key, name, id).map(|button| {
                        g.style(g.flex(button), |style| {
                            style.put(style.layout.align_items, 4u8);
                            style.put(style.layout.justify_content, 4u8);
                            style.put(style.layout.position, 1u8);
                            style.px::<4>(style.layout.inset, 0.0);
                            style.put(style.layout.overflow, [2u8; 2]);
                            style.put(style.layout.opacity, 1u32);
                            style.put(style.layout.opacity + 4, 0.0f32);
                        })
                    });
                    let area = g.style(g.div(), |style| {
                        style.px::<2>(style.layout.size, 24.0);
                        style.flex_shrink(0.0);
                    });
                    match button {
                        Some(button) => g.child(g.child(area, button), avatar),
                        None => g.child(area, avatar),
                    }
                });
                let line = match avatar {
                    Some(avatar) => g.child(row(8.0), avatar),
                    None => row(8.0),
                };
                let line = g.child(line, g.text(name, 14.0, 0.0, TEXT));
                body = g.child(body, line);
            }
        }
    }
    if let Some(more) = &shown.more {
        body = g.child(body, g.text(more, 12.0, 0.0, MUTED));
    }
    body
}

fn hookable(image: &Image, targets: &Targets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    crate::utils::arguments::forwards(image, targets.pill, 6)
        .and(crate::utils::arguments::forwards(image, targets.row, 3))
        .and(crate::utils::arguments::forwards(image, targets.adapters[0], 4))
        .and(crate::utils::arguments::forwards(image, targets.adapters[1], 4))
        .and(crate::utils::arguments::forwards(image, targets.listeners[0], 4))
        .and(crate::utils::arguments::forwards(image, targets.listeners[1], 4))
        .map_err(|refusal| refusal.describe("ClickableRoles"))
}

pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(targets) => targets,
        Err(err) => return err,
    };
    if let Err(refusal) = hookable(image, &targets) {
        return refusal;
    }
    let _ = CLICK.set(targets.click);
    #[cfg(target_arch = "x86_64")]
    let hooks = [
        (targets.pill, pill_detour as *const () as usize, &PILL_TRAMP),
        (targets.row, row_detour as *const () as usize, &ROW_TRAMP),
        (
            targets.adapters[0],
            roles_adapter_detour as *const () as usize,
            &ADAPTER_TRAMPS[0],
        ),
        (
            targets.adapters[1],
            members_adapter_detour as *const () as usize,
            &ADAPTER_TRAMPS[1],
        ),
        (
            targets.listeners[0],
            first_listener_detour as *const () as usize,
            &LISTENER_TRAMPS[0],
        ),
        (
            targets.listeners[1],
            second_listener_detour as *const () as usize,
            &LISTENER_TRAMPS[1],
        ),
    ];
    #[cfg(target_arch = "aarch64")]
    let hooks = [
        (targets.pill, pill_detour as *const () as usize, &PILL_TRAMP),
        (
            targets.adapters[0],
            roles_adapter_detour as *const () as usize,
            &ADAPTER_TRAMPS[0],
        ),
        (
            targets.adapters[1],
            members_adapter_detour as *const () as usize,
            &ADAPTER_TRAMPS[1],
        ),
        (
            targets.listeners[0],
            first_listener_detour as *const () as usize,
            &LISTENER_TRAMPS[0],
        ),
        (
            targets.listeners[1],
            second_listener_detour as *const () as usize,
            &LISTENER_TRAMPS[1],
        ),
    ];
    // SAFETY: each detour takes the arguments its target reads and calls it through the trampoline.
    match unsafe { Hook::install_all(&hooks) } {
        Ok(()) => format!(
            "ClickableRoles: hooked the role pill at {:#x}, the member row at {:#x} and the adapters at {:#x}, {:#x}",
            targets.pill - image.base,
            targets.row - image.base,
            targets.adapters[0] - image.base,
            targets.adapters[1] - image.base,
        ),
        Err((at, err)) => format!("ClickableRoles: hook at {:#x} failed: {err}", at - image.base),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_shown_member_reuses_its_place_id_up_to_the_visible_cap() {
        let first = member_button_id(0).unwrap();
        assert!(core::ptr::eq(first, member_button_id(0).unwrap()));
        assert_eq!(member_button_id(MAX_VISIBLE_MEMBERS - 1), Some("clickable-roles-19"));
        assert_eq!(member_button_id(MAX_VISIBLE_MEMBERS), None);
    }

    #[test]
    fn a_taken_click_field_or_a_failed_allocation_takes_no_payload() {
        let mut taken = false;
        let mut field = [7, 0];
        // SAFETY: the field is taken, so nothing is allocated.
        unsafe {
            fill(
                &mut field,
                &DECORATION,
                || unreachable!(),
                || {
                    taken = true;
                    [0, 0]
                },
            )
        };
        assert_eq!(field, [7, 0]);
        let mut field = [0, 0];
        // SAFETY: the allocation fails, so nothing is written.
        unsafe {
            fill(&mut field, &DECORATION, std::ptr::null_mut, || {
                taken = true;
                [0, 0]
            })
        };
        assert_eq!(field, [0, 0]);
        assert!(!taken);
    }

    #[test]
    fn a_decoration_click_owns_its_payload_until_phoenix_drops_it() {
        let mut rc = Box::new([0usize; 4]);
        let mut field = [0, 0];
        // SAFETY: the box is 32 bytes aligned to 8 and the payload is the two words `DECORATION` takes.
        unsafe {
            fill(
                &mut field,
                &DECORATION,
                || rc.as_mut_ptr().cast(),
                || leaked_text::leak("{\"userId\":\"390884143749136386\"}"),
            )
        };
        assert_eq!(field, [rc.as_ptr() as usize, &DECORATION as *const AnyVtable as usize]);
        assert_eq!(rc[..2], [1, 1]);
        // SAFETY: the Rc data holds the text `fill` took, which lives until the drop below.
        let text = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(rc[2] as *const u8, rc[3])) };
        assert_eq!(text, "{\"userId\":\"390884143749136386\"}");
        let leaked = [rc[2], rc[3]];
        leaked_text::take_freed();
        // SAFETY: Phoenix drops the data of the Rc once, as here.
        unsafe { (DECORATION.drop)(rc[2..].as_mut_ptr().cast()) };
        assert_eq!(leaked_text::take_freed(), [leaked]);
    }

    #[test]
    fn locates_the_role_pill_the_member_row_and_the_adapters() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "clickable_roles");
            let pill = unique(functions_referencing(&image, b"\rprofile-role-\xc0"), "role pill");
            let row = unique(functions_referencing(&image, b"member-group-host"), "member list row");
            let click = locate_click(&image).ok();
            pins.pin("pill", Some(at(pill.unwrap())));
            pins.pin("row", Some(at(row.unwrap())));
            pins.pin(
                "roles_adapter",
                Some(at(locate_adapter(&image, MESSAGE_TYPES[0]).unwrap())),
            );
            pins.pin(
                "members_adapter",
                Some(at(locate_adapter(&image, MESSAGE_TYPES[1]).unwrap())),
            );
            for (index, listener) in locate_listeners(&image).expect(variable).into_iter().enumerate() {
                pins.pin(&format!("listeners.{index}"), Some(at(listener)));
            }
            pins.pin("make_mut", click.map(|c| at(c.make_mut)));
            pins.pin("click_offset", click.map(|c| Offset(c.field)));
        }
    }
}
