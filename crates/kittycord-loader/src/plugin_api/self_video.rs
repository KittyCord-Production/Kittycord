use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::patches::locate::functions_referencing;
use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value as Held};
use crate::utils::image::{Image, SMALL_CALLEE_MAX_BYTES, Slots, Survivors, choose};
use crate::utils::ops::{Op, Operand, Reg, Target};

const KNOWN: u8 = 1;
const ON: u8 = 2;

static CAMERA: OnceLock<Camera> = OnceLock::new();
static STATE: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    toggle: usize,
    app: u8,
    global: usize,
    client: usize,
    video: usize,
}

// Phoenix's Toggle Camera keybind calls toggle with no window, no follow-up, newer builds a zero source, and the app
// last. Toggle takes the voice global from the app through a wrapper that panics without one, and reads whether the
// camera is on from a settings snapshot of the client's state, older builds inline and newer ones in a helper.
pub fn locate(image: &Image) -> Result<Camera, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("self video"))?;
    let output = flow::output_register(abi);
    let client_argument = flow::argument_registers(abi)
        .iter()
        .position(|&reg| reg != output)
        .unwrap_or(0);
    let called = |op: Op| match op {
        Op::Call(Target::Direct(callee)) => Some(callee),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
        _ => None,
    };
    let first_call = |function: usize, argument: Held| {
        let (start, end) = image.function_bounds(function)?;
        flow::walk(image, start, end, |insn, state| match insn.op {
            Op::Call(_) => ControlFlow::Break(called(insn.op).filter(|_| state.argument(0) == argument)),
            _ => ControlFlow::Continue(()),
        })?
    };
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
    let snapshot_read = |function: usize, client: Held| {
        let (start, end) = image.function_bounds(function)?;
        let mut snapshot = None;
        flow::walk(image, start, end, |insn, state| {
            match insn.op {
                Op::Call(_)
                    if snapshot.is_none()
                        && state.argument(client_argument) == client
                        && let Some(callee) = called(insn.op)
                        && let Held::Stack(buffer) = state.value(output) =>
                {
                    snapshot = Some((callee, buffer));
                }
                Op::Load { mem, size: 1, .. }
                    if let Some((callee, buffer)) = snapshot
                        && let Held::Stack(at) = state.address(mem, 0) =>
                {
                    return ControlFlow::Break((callee, at - buffer));
                }
                _ => {}
            }
            ControlFlow::Continue(())
        })
    };
    let stubs = functions_referencing(image, b"handleCameraUnavailable");
    let callers = |function: usize| {
        image
            .callers(function)
            .into_iter()
            .filter_map(|site| image.function_start(site))
    };
    let candidates: BTreeSet<usize> = stubs
        .iter()
        .copied()
        .chain(
            stubs
                .iter()
                .flat_map(|&stub| callers(stub))
                .flat_map(|caller| std::iter::once(caller).chain(callers(caller))),
        )
        .collect();
    let (toggle, app, wrapper, client, snapshot, field) = choose(candidates, Survivors::One, |candidate| {
        let refused = || {
            format!(
                "{:#x} reads no camera state from a settings snapshot",
                candidate - image.base
            )
        };
        let (start, end) = image.function_bounds(candidate).ok_or("no bounds")?;
        // arm64 applies the accessor in place as an outlined run, so the client is whatever it leaves in x0.
        let (mut wrapper, mut accessor) = (None, None);
        let decide = flow::walk(image, start, end, |insn, state| {
            if let Some((offset, None)) = accessor {
                accessor = Some((offset, Some(state.value(Reg(0)))));
            }
            let Some(callee) = called(insn.op) else {
                return ControlFlow::Continue(());
            };
            let Some(_) = wrapper else {
                return match state.argument(0) {
                    Held::Argument(app @ 2..=3) => {
                        wrapper = Some((callee, app));
                        ControlFlow::Continue(())
                    }
                    _ => ControlFlow::Break(None),
                };
            };
            let Some((_, Some(client))) = accessor else {
                accessor = accessor.or_else(|| offset_returned(callee).map(|offset| (offset, None)));
                return ControlFlow::Continue(());
            };
            if state.argument(0) == client {
                return ControlFlow::Break(Some(callee));
            }
            ControlFlow::Continue(())
        })
        .flatten();
        let (Some((wrapper, app)), Some((client, Some(held)))) = (wrapper, accessor) else {
            return Err(refused());
        };
        let (snapshot, field) = snapshot_read(candidate, held)
            .or_else(|| snapshot_read(first_call(decide?, Held::Argument(0))?, Held::Argument(0)))
            .ok_or_else(refused)?;
        Ok((candidate, app, wrapper, client, snapshot, field))
    })
    .named("toggle camera")?;
    let global = first_call(wrapper, Held::Argument(0)).ok_or("the voice global wrapper calls no lookup first")?;

    let (start, end) = image
        .function_bounds(snapshot)
        .ok_or_else(|| format!("no function at the settings snapshot {:#x}", snapshot - image.base))?;
    // As in self_voice, arm64 reaches far fields through an add to the state pointer, which `flow` does not
    // follow, so the walk keeps each register's offset into the state and the state offset each byte came from.
    // Linux spills the byte to the stack before copying it out.
    let state_pointer = Held::Loaded {
        from: Holder::Argument(0),
        offset: 0,
        size: 8,
    };
    let (mut into_state, mut loaded_from) = ([None; Reg::COUNT], [None; Reg::COUNT]);
    let mut spilled = BTreeMap::new();
    let video = flow::walk_with_output(image, start, end, |insn, state| {
        let base = |reg: Reg| {
            if state.value(reg) == state_pointer {
                Some(0)
            } else {
                into_state[reg.0 as usize]
            }
        };
        let (added, loaded) = match insn.op {
            Op::Add { dst, src, imm } => (base(src).map(|offset| (dst, offset + imm)), None),
            Op::Load { dst, mem, size: 1, .. } => (
                None,
                match state.address(mem, 0) {
                    Held::Stack(at) => spilled.get(&at).map(|&offset| (dst, offset)),
                    _ => mem
                        .base
                        .and_then(base)
                        .map(|offset| (dst, offset + insn.mem.map_or(0, |mem| mem.accessed()))),
                },
            ),
            Op::Store {
                src: Operand::Reg(reg),
                mem,
                size: 1,
                ..
            } => {
                match state.address(mem, 0) {
                    Held::Offset {
                        from: Holder::Output,
                        offset,
                    } if offset == field => return ControlFlow::Break(loaded_from[reg.0 as usize]),
                    Held::Stack(at) => match loaded_from[reg.0 as usize] {
                        Some(offset) => spilled.insert(at, offset as i64),
                        None => spilled.remove(&at),
                    },
                    _ => None,
                };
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
        ControlFlow::Continue(())
    })
    .flatten()
    .ok_or("the settings snapshot does not copy the camera state from the client")?;
    if !image.arm64 {
        for (target, count, name) in [(toggle, app as usize + 1, "toggle camera"), (global, 1, "voice global")] {
            arguments::forwards(image, target, count).map_err(|refusal| refusal.describe(name))?;
        }
    }
    Ok(Camera {
        toggle,
        app,
        global,
        client: client as usize,
        video,
    })
}

fn read(camera: &Camera, app: *mut c_void) -> u8 {
    // SAFETY: `global` is the app's voice global lookup, which returns null without one, and the global holds the
    // client's state pointer at `client`.
    unsafe {
        let global: extern "C" fn(*mut c_void) -> *const c_void = std::mem::transmute(camera.global);
        let found = global(app);
        if found.is_null() {
            return 0;
        }
        let state = *(found.byte_add(camera.client) as *const *const u8);
        KNOWN | if *state.add(camera.video) != 0 { ON } else { 0 }
    }
}

pub fn watch(app: *mut c_void) {
    if let Some(camera) = CAMERA.get() {
        STATE.store(read(camera, app), Ordering::Relaxed);
    }
}

pub fn install(image: &Image) -> String {
    let camera = match locate(image) {
        Ok(camera) => camera,
        Err(error) => return format!("self video: {error}"),
    };
    let _ = CAMERA.set(camera);
    natives::register("selfVideo", |_| {
        let state = STATE.load(Ordering::Relaxed);
        Ok(if state & KNOWN == 0 {
            Value::Null
        } else {
            Value::Bool(state & ON != 0)
        })
    });
    natives::register("toggleSelfVideo", |_| {
        let Some(&camera) = CAMERA.get() else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(notifications::run_on_app(move |app| {
            if read(&camera, app) & KNOWN == 0 {
                return;
            }
            let mut arguments = [std::ptr::null_mut(); 4];
            arguments[camera.app as usize] = app;
            // SAFETY: `toggle` is Phoenix's camera toggle, which takes an optional window, an optional follow-up,
            // on newer builds a source, and the app at `camera.app`. The voice global its wrapper would panic
            // without is there.
            let toggle: extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) =
                unsafe { std::mem::transmute(camera.toggle) };
            toggle(arguments[0], arguments[1], arguments[2], arguments[3]);
        })))
    });
    format!("self video: toggle at {:#x}", camera.toggle - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_self_video() {
        use crate::utils::pins::{Address, Index, Offset, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let camera = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "self_video");
            pins.pin("toggle", Some(Address(camera.toggle - image.base)));
            pins.pin("app_argument", Some(Index(camera.app as usize)));
            pins.pin("global", Some(Address(camera.global - image.base)));
            pins.pin("client_offset", Some(Offset(camera.client)));
            pins.pin("video_offset", Some(Offset(camera.video)));
        }
    }
}
