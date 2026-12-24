use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::Mnemonic;
use serde_json::{Value, json};

use super::locate::{functions_referencing, read_u32, x86_code, x86_entry};
use crate::plugin_api::extensions;
use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Target as CallTarget};

const WORKSPACE: &str = "discord_desktop_workspace::workspace::Workspace";
const LINK: &[u8] = b"discord_desktop_workspace::nav::channel_links::<impl discord_desktop_workspace::workspace::Workspace>::open_channel_link_as::{{closure}}";

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static UPDATE: AtomicUsize = AtomicUsize::new(0);
static OPEN: AtomicUsize = AtomicUsize::new(0);
static HANDLE: Mutex<[u64; 4]> = Mutex::new([0; 4]);

#[repr(C)]
pub(crate) struct Vtable {
    pub(crate) drop: usize,
    pub(crate) size: usize,
    pub(crate) align: usize,
    pub(crate) call: [*const c_void; 3],
}

// SAFETY: the vtable contains only immutable function pointers and layout data.
unsafe impl Sync for Vtable {}

static IN_WORKSPACE: Vtable = Vtable {
    drop: 0,
    size: size_of::<Target>(),
    align: align_of::<Target>(),
    call: [in_workspace as *const c_void; 3],
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Target {
    guild: u64,
    channel: u64,
    message: u64,
}

#[derive(Debug)]
struct Found {
    show: usize,
    open: usize,
    update: usize,
}

fn caller_functions(image: &Image, function: usize) -> Vec<usize> {
    let mut callers: Vec<usize> = image
        .callers(function)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    callers
}

fn locate(image: &Image) -> Result<Found, String> {
    let mut opens: Vec<usize> = Vec::new();
    let mut links = functions_referencing(image, LINK);
    let explicit_mode = links.is_empty();
    if explicit_mode {
        links = functions_referencing(image,b"discord_desktop_workspace::nav::channel_links::<impl discord_desktop_workspace::workspace::Workspace>::open_channel_link_as::{{closure}}");
    }
    for mut function in links {
        while let [caller] = caller_functions(image, function)[..] {
            function = caller;
        }
        if explicit_mode {
            x86_entry(image, function, 9)?;
            for wrapper in caller_functions(image, function) {
                let Some((_, end)) = image.function_bounds(wrapper) else {
                    continue;
                };
                if flow::walk(image, wrapper, end, |ins, state| {
                    if let Op::Call(CallTarget::Direct(target)) = ins.op {
                        return ControlFlow::Break(
                            target == function
                                && state.argument(6) == flow::Value::Constant(0)
                                && state.argument(7) == flow::Value::Argument(6),
                        );
                    }
                    ControlFlow::Continue(())
                }) == Some(true)
                {
                    opens.push(x86_entry(image, wrapper, 8)?);
                }
            }
            continue;
        }
        opens.push(function);
    }
    opens.sort_unstable();
    opens.dedup();
    let [open] = opens[..] else {
        return Err(format!("open_channel_link not unique ({} matches)", opens.len()));
    };
    let file = b"ops/navigation.rs";
    let logged = image.functions_at_column(file, 44);
    let mut selects = image.functions_at_column(file, 26);
    selects.retain(|function| logged.contains(function));
    let [(select, _)] = selects[..] else {
        return Err(format!("navigation select op not unique ({} matches)", selects.len()));
    };
    let mut shows: BTreeMap<usize, usize> = BTreeMap::new();
    for wrapper in caller_functions(image, select) {
        for caller in caller_functions(image, wrapper) {
            *shows.entry(caller).or_default() += 1;
        }
    }
    shows.retain(|_, calls| *calls >= 3);
    let [show] = shows.into_keys().collect::<Vec<_>>()[..] else {
        return Err("show_channel not unique".to_owned());
    };
    Ok(Found {
        show: x86_entry(image, show, 5)?,
        open,
        update: locate_update(image)?,
    })
}

fn locate_update(image: &Image) -> Result<usize, String> {
    let mut uses: BTreeMap<usize, usize> = BTreeMap::new();
    for site in image
        .find(WORKSPACE.as_bytes())
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
    {
        let Some((_, end)) = image.function_bounds(site) else {
            continue;
        };
        let reach = if image.arm64 { end } else { end.min(site + 0x100) };
        if let Some(&(_, target)) = image.branches(site, reach, Callees::CALLS).first() {
            *uses.entry(target).or_default() += 1;
        }
    }
    uses.retain(|&target, _| {
        image.function_bounds(target).is_some_and(|(start, end)| {
            if image.arm64 {
                (start..end)
                    .step_by(4)
                    .any(|pc| read_u32(image, pc).is_some_and(|word| matches!(arm64::decode(word, pc), Ins::Ret)))
            } else {
                x86_code(image, start, end)
                    .iter()
                    .any(|ins| ins.mnemonic() == Mnemonic::Ret)
            }
        })
    });
    let mut ranked: Vec<(usize, usize)> = uses.into_iter().map(|(target, count)| (count, target)).collect();
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    match ranked[..] {
        [(_, update)] => Ok(update),
        [(first, update), (second, _), ..] if first >= 2 * second => Ok(update),
        _ => Err("update_entity not clear".to_owned()),
    }
}

pub unsafe fn remember(entity: *const u64, name: *const u8, len: usize, data: *const *const u64) {
    if len != WORKSPACE.len()
        || (data as usize) < 0x10000
        || std::slice::from_raw_parts(name, len) != WORKSPACE.as_bytes()
    {
        return;
    }
    if data.add(1).read() == entity {
        *HANDLE.lock().unwrap_or_else(|err| err.into_inner()) = entity.cast::<[u64; 4]>().read();
    }
}

pub(crate) fn update_entity() -> Option<usize> {
    Some(UPDATE.load(Ordering::Relaxed)).filter(|&update| update != 0)
}

pub(crate) fn workspace_accessory_id() -> u64 {
    HANDLE.lock().unwrap_or_else(|error| error.into_inner())[0]
}

type Show = extern "C-unwind" fn(*mut c_void, u64, u64, u64, *const [u64; 5]);

extern "C-unwind" fn show_detour(workspace: *mut c_void, channel: u64, tag: u64, message: u64, cx: *const [u64; 5]) {
    // SAFETY: Phoenix passes its &mut Context<Workspace>, the app and then the WeakEntity.
    let [_, handle @ ..] = unsafe { cx.read() };
    *HANDLE.lock().unwrap_or_else(|err| err.into_inner()) = handle;
    extensions::record_active_channel(channel);
    // SAFETY: set before the entry is patched.
    let original: Show = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(workspace, channel, tag, message, cx);
    if extensions::is_snowflake(channel) {
        let guild = crate::api::state::channel_guild_id(channel).filter(|&guild| extensions::is_snowflake(guild));
        crate::bridge::dispatch_event(
            "equicord:channel-select",
            json!({ "channelId": channel.to_string(), "guildId": guild.map(|guild| guild.to_string()) }),
        );
    }
}

unsafe extern "C-unwind" fn in_workspace(
    target: *const Target,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let [id, counts, low, high] = *HANDLE.lock().unwrap_or_else(|err| err.into_inner());
    let mut cx = [app as u64, id, counts, low, high];
    // SAFETY: open() keeps the target alive for the update, and Phoenix leases the workspace to this closure.
    unsafe {
        let Target {
            guild,
            channel,
            message,
        } = *target;
        let open: extern "C-unwind" fn(*mut c_void, u64, u64, u64, u64, u64, u64, *mut [u64; 5]) =
            std::mem::transmute(OPEN.load(Ordering::Relaxed));
        open(
            workspace,
            (guild != 0) as u64,
            guild,
            channel,
            (message != 0) as u64,
            message,
            0,
            &mut cx,
        );
    }
}

fn open(app: *mut c_void, target: Target) {
    let handle = *HANDLE.lock().unwrap_or_else(|err| err.into_inner());
    if handle[0] == 0 {
        return crate::log("open_channel: Phoenix has no workspace yet");
    }
    // SAFETY: the type-erased App::update_entity takes the app, the entity, its type name and a boxed closure's data
    // and vtable. Phoenix handed out this handle, and the closure only borrows the target.
    unsafe {
        let update: extern "C-unwind" fn(*mut c_void, *const [u64; 4], *const u8, usize, *const Target, *const Vtable) =
            std::mem::transmute(UPDATE.load(Ordering::Relaxed));
        update(
            app,
            &handle,
            WORKSPACE.as_ptr(),
            WORKSPACE.len(),
            &target,
            &IN_WORKSPACE,
        );
    }
}

fn parse(args: &Value) -> Result<Target, String> {
    let id = |index: usize| match &args[index] {
        Value::Null => Ok(0),
        value => value
            .as_str()
            .and_then(|id| id.parse().ok())
            .filter(|&id| extensions::is_snowflake(id))
            .ok_or_else(|| format!("openChannel: argument {} is not a Discord id", index + 1)),
    };
    let (channel, guild, message) = (id(0)?, id(1)?, id(2)?);
    if channel == 0 {
        return Err("openChannel: argument 1 is not a Discord id".to_owned());
    }
    Ok(Target {
        guild,
        channel,
        message,
    })
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("open_channel: {err}"),
    };
    UPDATE.store(found.update, Ordering::Relaxed);
    OPEN.store(found.open, Ordering::Relaxed);
    // SAFETY: the target starts Workspace::show_channel and the detour forwards every argument it takes.
    match unsafe { Hook::install(found.show, show_detour as *const () as usize, &TRAMPOLINE) } {
        Ok(_) => {
            natives::register("openChannel", |args| {
                let target = parse(args)?;
                Ok(Value::Bool(notifications::run_on_app(move |app| open(app, target))))
            });
            format!("open_channel: hooked at {:#x}", found.show - image.base)
        }
        Err(err) => format!("open_channel: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Target;

    #[test]
    fn locates_the_navigation() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = crate::utils::pins::Pins::open(&image, "open_channel");
            pins.address("show_channel", found.show);
            pins.address("open_channel_link", found.open);
            pins.address("update_entity", found.update);
        }
    }

    #[test]
    fn ids_are_checked_before_anything_runs() {
        assert_eq!(
            super::parse(&json!(["848339671629299742", null, "848339671629299743"])),
            Ok(Target {
                guild: 0,
                channel: 848339671629299742,
                message: 848339671629299743,
            })
        );
        assert_eq!(
            super::parse(&json!([null])),
            Err("openChannel: argument 1 is not a Discord id".to_owned())
        );
        assert_eq!(
            super::parse(&json!(["848339671629299742", "general"])),
            Err("openChannel: argument 2 is not a Discord id".to_owned())
        );
    }
}
