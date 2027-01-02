use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use serde_json::Value;

use crate::api::gateway;
use crate::patches::locate::functions_referencing;
use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::Op;

const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

static KEY: AtomicUsize = AtomicUsize::new(0);
static GET: AtomicUsize = AtomicUsize::new(0);
static SET: AtomicUsize = AtomicUsize::new(0);
static CHANGED_TRAMP: AtomicUsize = AtomicUsize::new(0);
static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

type Key = extern "C-unwind" fn(*mut [u64; 8], *mut c_void);
type Get = extern "C-unwind" fn(*mut [u8; 32], u64, u64, *mut c_void);
type Set = extern "C-unwind" fn(u64, u64, *mut c_void, *const u64);
type Changed = extern "C-unwind" fn(u64, u64, u64, u64, *mut c_void);

#[derive(Debug)]
struct Found {
    key: usize,
    get: usize,
    set: usize,
    changed: usize,
}

fn caller_functions(image: &Image, function: usize) -> BTreeSet<usize> {
    image
        .callers(function)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect()
}

fn common_callees(image: &Image, functions: &BTreeSet<usize>) -> BTreeSet<usize> {
    functions
        .iter()
        .map(|&function| {
            image
                .callees(function, Callees::CALLS)
                .into_iter()
                .collect::<BTreeSet<_>>()
        })
        .reduce(|common, next| &common & &next)
        .unwrap_or_default()
}

fn locate(image: &Image) -> Result<Found, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let type_users = functions_referencing(image, b"discord_desktop_app_api::platform::prefs::StreamerMode");
    let (to_json, setters, common, changed) = choose(
        functions_referencing(image, b"StreamerModeSettings"),
        Survivors::One,
        |serialize| {
            let [wrapper] = caller_functions(image, serialize).into_iter().collect::<Vec<_>>()[..] else {
                return Err("not called from one function".to_owned());
            };
            let setters = caller_functions(image, wrapper);
            if setters.len() < 4 {
                return Err("its wrapper has few callers".to_owned());
            }
            let common = common_callees(image, &setters);
            let changed = choose(common.iter().copied(), Survivors::One, |callee| {
                if image
                    .callees(callee, Callees::DIRECT)
                    .iter()
                    .any(|target| type_users.contains(target))
                {
                    Ok(callee)
                } else {
                    Err("does not apply the pref".to_owned())
                }
            })
            .named("streamer mode change handler")?;
            Ok((wrapper, setters, common, changed))
        },
    )
    .named("StreamerModeSettings serializer")?;
    let fields = functions_referencing(image, b"autoToggle");
    let get = choose(common.iter().copied(), Survivors::One, |callee| {
        if callee == to_json {
            return Err("the serializer".to_owned());
        }
        let mut reached = BTreeSet::from([callee]);
        for _ in 0..3 {
            reached = reached
                .into_iter()
                .flat_map(|function| image.callees(function, Callees::CALLS))
                .collect();
            if !reached.is_disjoint(&fields) {
                return Ok(callee);
            }
        }
        Err("does not read the pref".to_owned())
    })
    .named("streamer mode getter")?;
    let set = setters
        .iter()
        .copied()
        .filter(|&setter| {
            let Some((start, end)) = image.function_bounds(setter) else {
                return false;
            };
            flow::walk(image, start, end, |insn, state| {
                let Op::Load { mem, size, .. } = insn.op else {
                    return ControlFlow::Continue(());
                };
                match state.load(mem, 0, size) {
                    flow::Value::Loaded {
                        from: Holder::Argument(3),
                        offset: 0,
                        size,
                    } => ControlFlow::Break(size == 8),
                    _ => ControlFlow::Continue(()),
                }
            })
            .unwrap_or(false)
        })
        .max_by_key(|&setter| (caller_functions(image, setter).len(), setter))
        .ok_or("no streamer mode setter takes the whole settings")?;
    let key = common_callees(image, &caller_functions(image, set))
        .into_iter()
        .filter(|callee| image.callees(changed, Callees::CALLS).contains(callee))
        .collect::<Vec<_>>();
    let [key] = key[..] else {
        return Err(format!("account key not unique ({} matches)", key.len()));
    };
    for (function, arguments, name) in [
        (key, 2, "account key"),
        (get, 4, "streamer mode getter"),
        (set, 4, "streamer mode setter"),
        (changed, 5, "streamer mode change handler"),
    ] {
        crate::utils::arguments::forwards(image, function, arguments).map_err(|refusal| refusal.describe(name))?;
    }
    Ok(Found { key, get, set, changed })
}

fn account(app: *mut c_void) -> Option<(u64, u64)> {
    let mut out = [0u64; 8];
    // SAFETY: the account key helper writes an Option of the signed in account's two key words through the pointer.
    let key: Key = unsafe { std::mem::transmute(KEY.load(Ordering::Acquire)) };
    key(&mut out, app);
    (out[0] as u8 != 0).then_some((out[1], out[2]))
}

fn settings(app: *mut c_void, (a, b): (u64, u64)) -> u64 {
    let mut out = [0u8; 32];
    // SAFETY: the getter writes the pref record, its eight flag bytes four bytes in.
    let get: Get = unsafe { std::mem::transmute(GET.load(Ordering::Acquire)) };
    get(&mut out, a, b, app);
    u64::from_le_bytes(out[4..12].try_into().unwrap_or_default())
}

fn refresh(app: *mut c_void) {
    if let Some(key) = account(app) {
        STATE.store(if settings(app, key) & 1 != 0 { ON } else { OFF }, Ordering::Release);
    }
}

fn set_enabled(app: *mut c_void, enabled: bool) {
    let Some(key) = account(app) else {
        return crate::log("streamer mode: no signed in account");
    };
    let current = settings(app, key);
    let wanted = current & !1 | u64::from(enabled);
    if wanted == current {
        return;
    }
    // SAFETY: the setter takes the account key, the app and the new flag bytes, and saves and applies them.
    let set: Set = unsafe { std::mem::transmute(SET.load(Ordering::Acquire)) };
    set(key.0, key.1, app, &wanted);
}

extern "C-unwind" fn changed_detour(a: u64, b: u64, old: u64, new: u64, app: *mut c_void) {
    // SAFETY: set before the entry is patched, and holds a function of this type.
    let original: Changed = unsafe { std::mem::transmute(CHANGED_TRAMP.load(Ordering::Acquire)) };
    original(a, b, old, new, app);
    STATE.store(if new & 1 != 0 { ON } else { OFF }, Ordering::Release);
    if (old ^ new) & 1 != 0 {
        let data = serde_json::json!({ "enabled": new & 1 != 0 }).to_string();
        let _ = std::panic::catch_unwind(|| gateway::emit("equicord:streamer-mode", &data));
    }
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("streamer mode: {error}"),
    };
    KEY.store(found.key, Ordering::Release);
    GET.store(found.get, Ordering::Release);
    SET.store(found.set, Ordering::Release);
    // SAFETY: the target is the change handler every setter calls, and the detour has its type.
    if let Err(error) = unsafe { Hook::install(found.changed, changed_detour as *const () as usize, &CHANGED_TRAMP) } {
        return format!("streamer mode: hook failed: {error}");
    }
    gateway::after(gateway::Owner::new(), "READY", |_, _| {
        let _ = notifications::on_app(refresh);
    });
    natives::register("streamerMode", |_| match STATE.load(Ordering::Acquire) {
        UNKNOWN => Ok(Value::Null),
        state => Ok(Value::Bool(state == ON)),
    });
    natives::register("setStreamerMode", |args| {
        let enabled = args[0].as_bool().ok_or("setStreamerMode expects a boolean")?;
        Ok(Value::Bool(notifications::run_on_app(move |app| {
            set_enabled(app, enabled)
        })))
    });
    format!("streamer mode: hooked at {:#x}", found.changed - image.base)
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_streamer_mode() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = crate::utils::pins::Pins::open(&image, "streamer_mode");
            pins.address("account_key", found.key);
            pins.address("get", found.get);
            pins.address("set", found.set);
            pins.address("changed", found.changed);
        }
    }
}
