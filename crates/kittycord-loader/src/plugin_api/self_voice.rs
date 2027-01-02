use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::{Value, json};

use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value as Held};
use crate::utils::image::{Image, SMALL_CALLEE_MAX_BYTES, Slots};
use crate::utils::ops::{Mem, Op, Operand, Reg, Target};

// The source Phoenix's own ToggleMute and ToggleDeafen keybinds pass. It skips the button telemetry.
const KEYBIND: u8 = 1;
const KNOWN: u8 = 1;
const MUTE: u8 = 2;
const DEAF: u8 = 4;

static VOICE: OnceLock<Voice> = OnceLock::new();
static STATE: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voice {
    toggle_mute: usize,
    toggle_deafen: usize,
    global: usize,
    client: usize,
    mute: usize,
    deaf: usize,
}

// toggle_mute and toggle_deafen take the source and the app, and first log the press with the source, whether it
// is deafen and the app. That log finds the voice global from the app, the client in it, and for deafen reads a
// settings snapshot that copies self mute and self deaf out of the client's state.
pub fn locate(image: &Image) -> Result<Voice, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("self voice"))?;
    let mut wrappers: Vec<usize> = image
        .functions_in_file(b"discord-desktop-voice/src/voice/mute_toggles.rs")
        .into_iter()
        .flat_map(|(start, _)| image.callers(start))
        .filter_map(|site| image.function_start(site))
        .collect();
    wrappers.sort_unstable();
    wrappers.dedup();
    let [first, second] = wrappers[..] else {
        return Err(format!("{} callers of the mute toggles, expected 2", wrappers.len()));
    };
    let called = |op: Op| match op {
        Op::Call(Target::Direct(callee)) => Some(callee),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
        _ => None,
    };
    let telemetry = |wrapper: usize| {
        let (start, end) = image.function_bounds(wrapper)?;
        flow::walk(image, start, end, |insn, state| match insn.op {
            Op::Call(_) => ControlFlow::Break(
                called(insn.op)
                    .filter(|_| state.argument(0) == Held::Argument(0) && state.argument(2) == Held::Argument(1))
                    .map(|callee| (callee, state.argument(1) == Held::Constant(0))),
            ),
            _ => ControlFlow::Continue(()),
        })?
    };
    let (Some((log, first_mutes)), Some((other, second_mutes))) = (telemetry(first), telemetry(second)) else {
        return Err("a mute toggle does not log its source first".to_owned());
    };
    let (toggle_mute, toggle_deafen) = match (first_mutes, second_mutes) {
        _ if log != other => return Err("the mute toggles log through different functions".to_owned()),
        (true, false) => (first, second),
        (false, true) => (second, first),
        _ => return Err("no single toggle logs itself as mute".to_owned()),
    };

    let (start, end) = image
        .function_bounds(log)
        .ok_or_else(|| format!("no function at the toggle log {:#x}", log - image.base))?;
    let output = flow::output_register(abi);
    let client_argument = flow::argument_registers(abi)
        .iter()
        .position(|&reg| reg != output)
        .unwrap_or(0);
    let offset_returned = |accessor: usize| {
        flow::walk(
            image,
            accessor,
            accessor + SMALL_CALLEE_MAX_BYTES,
            |insn, state| match insn.op {
                Op::Return => ControlFlow::Break(match state.value(Reg(0)) {
                    Held::Offset {
                        from: Holder::Argument(0),
                        offset,
                    } => Some(offset),
                    _ => None,
                }),
                _ => ControlFlow::Continue(()),
            },
        )?
    };
    let (mut global, mut accessor, mut snapshot) = (None, None, None);
    let deaf_field = flow::walk(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) if let Some(callee) = called(insn.op) => {
                let Some(found) = global else {
                    if state.argument(0) == Held::Argument(2) {
                        global = Some(callee);
                    }
                    return ControlFlow::Continue(());
                };
                let client = match state.argument(client_argument) {
                    Held::Returned(Some(returned)) => {
                        accessor.filter(|&(at, _)| at == returned).map(|(_, offset)| offset)
                    }
                    Held::Offset {
                        from: Holder::Returned(Some(returned)),
                        offset,
                    } if returned == found => Some(offset),
                    _ => None,
                };
                if accessor.is_none() && state.argument(0) == Held::Returned(Some(found)) {
                    accessor = offset_returned(callee).map(|offset| (callee, offset));
                } else if snapshot.is_none()
                    && let Some(client) = client
                    && let Held::Stack(buffer) = state.value(output)
                {
                    snapshot = Some((callee, buffer, client));
                }
            }
            Op::Load { mem, size: 1, .. }
                if let Some((_, buffer, _)) = snapshot
                    && let Held::Stack(at) = state.address(mem, 0) =>
            {
                return ControlFlow::Break(at - buffer);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .ok_or("the toggle log reads no field of a voice settings snapshot")?;
    let (Some(global), Some((snapshot, _, client))) = (global, snapshot) else {
        return Err("the toggle log does not reach the voice client".to_owned());
    };

    let (start, end) = image
        .function_bounds(snapshot)
        .ok_or_else(|| format!("no function at the settings snapshot {:#x}", snapshot - image.base))?;
    // arm64 reaches far fields through an add to the state pointer, which `flow` does not follow, so the walk keeps
    // each register's offset into the state and the state offset each byte was loaded from.
    let state_pointer = Held::Loaded {
        from: Holder::Argument(0),
        offset: 0,
        size: 8,
    };
    let (mut into_state, mut loaded_from) = ([None; Reg::COUNT], [None; Reg::COUNT]);
    let mut fields = [None; 2];
    flow::walk_with_output(image, start, end, |insn, state| {
        let base = |reg: Reg| {
            if state.value(reg) == state_pointer {
                Some(0)
            } else {
                into_state[reg.0 as usize]
            }
        };
        let (added, loaded) = match insn.op {
            Op::Add { dst, src, imm } => (base(src).map(|offset| (dst, offset + imm)), None),
            Op::Load {
                dst,
                mem: Mem { base: Some(reg), .. },
                size: 1,
                ..
            } => (
                None,
                base(reg).map(|offset| (dst, offset + insn.mem.map_or(0, |mem| mem.accessed()))),
            ),
            Op::Store {
                src: Operand::Reg(reg),
                mem,
                size: 1,
                ..
            } => {
                if let Held::Offset {
                    from: Holder::Output,
                    offset,
                } = state.address(mem, 0)
                    && let Some(field) = [deaf_field - 1, deaf_field].iter().position(|&field| field == offset)
                {
                    fields[field] = loaded_from[reg.0 as usize];
                }
                (None, None)
            }
            _ => (None, None),
        };
        for reg in 0..Reg::COUNT {
            if insn.writes & Reg(reg as u8).bit() != 0 {
                into_state[reg] = None;
                loaded_from[reg] = None;
            }
        }
        if let Some((reg, offset)) = added {
            into_state[reg.0 as usize] = Some(offset);
        }
        if let Some((reg, offset)) = loaded {
            loaded_from[reg.0 as usize] = Some(offset as usize);
        }
        ControlFlow::<()>::Continue(())
    });
    let [Some(mute), Some(deaf)] = fields else {
        return Err("the settings snapshot does not copy self mute and self deaf from the client".to_owned());
    };
    if deaf != mute + 1 {
        return Err(format!(
            "self mute at {mute:#x} and self deaf at {deaf:#x} are not side by side"
        ));
    }
    if !image.arm64 {
        for (target, count, name) in [
            (toggle_mute, 2, "toggle_mute"),
            (toggle_deafen, 2, "toggle_deafen"),
            (global, 1, "voice global"),
        ] {
            arguments::forwards(image, target, count).map_err(|refusal| refusal.describe(name))?;
        }
    }
    Ok(Voice {
        toggle_mute,
        toggle_deafen,
        global,
        client: client as usize,
        mute,
        deaf,
    })
}

fn read(voice: &Voice, app: *mut c_void) -> u8 {
    // SAFETY: `global` is the app's voice global lookup, which returns null without one, and the global holds the
    // client's state pointer at `client`.
    unsafe {
        let global: extern "C" fn(*mut c_void) -> *const c_void = std::mem::transmute(voice.global);
        let found = global(app);
        if found.is_null() {
            return 0;
        }
        let state = *(found.byte_add(voice.client) as *const *const u8);
        let mute = if *state.add(voice.mute) != 0 { MUTE } else { 0 };
        let deaf = if *state.add(voice.deaf) != 0 { DEAF } else { 0 };
        KNOWN | mute | deaf
    }
}

pub fn watch(app: *mut c_void) {
    let Some(voice) = VOICE.get() else { return };
    let state = read(voice, app);
    let before = STATE.swap(state, Ordering::Relaxed);
    if before != state && before & state & KNOWN != 0 {
        crate::bridge::dispatch_event(
            "equicord:self-voice-state",
            json!({ "mute": state & MUTE != 0, "deaf": state & DEAF != 0 }),
        );
    }
}

fn toggle(pick: fn(&Voice) -> usize) -> bool {
    let Some(target) = VOICE.get().map(pick) else {
        return false;
    };
    notifications::run_on_app(move |app| {
        // SAFETY: `target` is toggle_mute or toggle_deafen, which take the source and the app.
        let toggle: extern "C" fn(u8, *mut c_void) = unsafe { std::mem::transmute(target) };
        toggle(KEYBIND, app);
    })
}

pub fn install(image: &Image) -> String {
    let voice = match locate(image) {
        Ok(voice) => voice,
        Err(error) => return format!("self voice: {error}"),
    };
    let _ = VOICE.set(voice);
    natives::register("selfVoiceState", |_| {
        let state = STATE.load(Ordering::Relaxed);
        Ok(if state & KNOWN == 0 {
            Value::Null
        } else {
            json!({ "mute": state & MUTE != 0, "deaf": state & DEAF != 0 })
        })
    });
    natives::register("toggleSelfMute", |_| Ok(Value::Bool(toggle(|voice| voice.toggle_mute))));
    natives::register("toggleSelfDeaf", |_| {
        Ok(Value::Bool(toggle(|voice| voice.toggle_deafen)))
    });
    format!(
        "self voice: toggles at {:#x} and {:#x}",
        voice.toggle_mute - image.base,
        voice.toggle_deafen - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_self_voice() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let voice = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "self_voice");
            pins.pin("toggle_mute", Some(Address(voice.toggle_mute - image.base)));
            pins.pin("toggle_deafen", Some(Address(voice.toggle_deafen - image.base)));
            pins.pin("global", Some(Address(voice.global - image.base)));
            pins.pin("client_offset", Some(Offset(voice.client)));
            pins.pin("mute_offset", Some(Offset(voice.mute)));
            pins.pin("deaf_offset", Some(Offset(voice.deaf)));
        }
    }
}
