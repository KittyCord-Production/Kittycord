use std::ffi::c_void;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};
use serde_json::json;

use super::locate::{functions_referencing, read_u32, x86_code, x86_entry};
use crate::api::gateway;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static APP_API: AtomicUsize = AtomicUsize::new(0);
static FOCUSED: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, PartialEq)]
struct Found {
    alert: usize,
    app_api: usize,
    focused: usize,
}

fn locate(image: &Image) -> Result<Found, String> {
    let alerts: Vec<usize> = functions_referencing(image, b"message alert").into_iter().collect();
    let [alert] = alerts[..] else {
        return Err(format!("message alert not unique ({} matches)", alerts.len()));
    };
    let (start, end) = image.function_bounds(alert).ok_or("message alert has no bounds")?;
    if image.arm64 {
        let code: Vec<(usize, Ins)> = (start..end)
            .step_by(4)
            .filter_map(|pc| Some((pc, arm64::decode(read_u32(image, pc)?, pc))))
            .collect();
        let api = code
            .iter()
            .position(|(_, ins)| matches!(ins, Ins::Bl(_)))
            .ok_or("app API getter not found")?;
        let Ins::Bl(app_api) = code[api].1 else {
            return Err("app API getter not found".to_owned());
        };
        let focused = code[api..]
            .iter()
            .take(4)
            .find_map(|(_, ins)| match *ins {
                Ins::Load { rn: 0, offset, .. } => Some(offset as usize),
                _ => None,
            })
            .ok_or("focused getter not found")?;
        let shown: Vec<usize> = code
            .windows(3)
            .filter_map(|window| match [window[0].1, window[1].1, window[2].1] {
                [
                    Ins::Bl(target),
                    Ins::Store {
                        rt: 31,
                        offset: 0,
                        size: 1,
                        ..
                    },
                    Ins::Store {
                        rt: 0,
                        offset: 1,
                        size: 1,
                        ..
                    },
                ] => Some(target),
                _ => None,
            })
            .collect();
        let [alert] = shown[..] else {
            return Err(format!("shown result not unique ({} matches)", shown.len()));
        };
        return Ok(Found {
            alert,
            app_api,
            focused,
        });
    }
    let app_api = image
        .branches(start, end, Callees::CALLS)
        .first()
        .map(|&(_, target)| target)
        .ok_or("app API getter not found")?;
    let focused = x86_code(image, start, end)
        .into_iter()
        .skip_while(|ins| ins.mnemonic() != Mnemonic::Call)
        .take(8)
        .find(|ins| {
            (0..ins.op_count()).any(|op| ins.op_kind(op) == OpKind::Memory)
                && ins.memory_base() == Register::RAX
                && ins.memory_index() == Register::None
        })
        .map(|ins| ins.memory_displacement64() as usize)
        .ok_or("focused getter not found")?;
    Ok(Found {
        alert: x86_entry(image, alert, 6)?,
        app_api,
        focused,
    })
}

fn announce(channel: u64, message: u64, session: *mut c_void, app: *mut c_void) {
    // SAFETY: the alert calls the same getter with its app, and this slot of the table with its session and app.
    let focused = unsafe {
        let app_api: extern "C-unwind" fn(*mut c_void) -> *const u8 =
            std::mem::transmute(APP_API.load(Ordering::Relaxed));
        let table = app_api(app);
        !table.is_null() && {
            let focused: extern "C-unwind" fn(*mut c_void, *mut c_void) -> bool =
                std::mem::transmute(table.add(FOCUSED.load(Ordering::Relaxed)).cast::<usize>().read());
            focused(session, app)
        }
    };
    let data = json!({
        "channelId": channel.to_string(),
        "messageId": message.to_string(),
        "focused": focused,
    });
    let _ = catch_unwind(|| gateway::emit("equicord:notification", &data.to_string()));
}

#[cfg(not(target_arch = "aarch64"))]
type Alert = extern "C-unwind" fn(*mut [u8; 2], u64, u64, u64, *mut c_void, *mut c_void) -> *mut [u8; 2];

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn detour(
    out: *mut [u8; 2],
    channel: u64,
    message: u64,
    notify: u64,
    session: *mut c_void,
    app: *mut c_void,
) -> *mut [u8; 2] {
    // SAFETY: set before the entry is patched.
    let original: Alert = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    let result = original(out, channel, message, notify, session, app);
    // SAFETY: the alert just wrote its result there.
    if unsafe { out.read() } == [0, 1] {
        announce(channel, message, session, app);
    }
    result
}

#[cfg(target_arch = "aarch64")]
type Alert = extern "C-unwind" fn(u64, u64, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> bool;

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn detour(
    channel: u64,
    message: u64,
    outcome: *mut c_void,
    settings: *mut c_void,
    session: *mut c_void,
    app: *mut c_void,
) -> bool {
    // SAFETY: set before the entry is patched.
    let original: Alert = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    let shown = original(channel, message, outcome, settings, session, app);
    if shown {
        announce(channel, message, session, app);
    }
    shown
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("message_alerts: {err}"),
    };
    APP_API.store(found.app_api, Ordering::Relaxed);
    FOCUSED.store(found.focused, Ordering::Relaxed);
    // SAFETY: the target starts the message alert and the detour forwards every argument it takes.
    match unsafe { Hook::install(found.alert, detour as *const () as usize, &TRAMPOLINE) } {
        Ok(_) => format!("message_alerts: hooked at {:#x}", found.alert - image.base),
        Err(err) => format!("message_alerts: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_message_alert() {
        use crate::utils::pins::{Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "message_alerts");
            pins.address("alert", found.alert);
            pins.address("app_api", found.app_api);
            pins.pin("focused_offset", Offset(found.focused));
        }
    }
}
