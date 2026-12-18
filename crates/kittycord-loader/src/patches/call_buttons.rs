use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::plugin_api::tweaks::Tweak;
use crate::utils::flow::{self, Holder, Value};
#[cfg(target_arch = "x86_64")]
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

use super::locate::functions_referencing;

#[cfg(target_arch = "x86_64")]
static TRAMP: AtomicUsize = AtomicUsize::new(0);
static VIDEO: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallButtons {
    pub func: usize,
    pub video: usize,
}

pub fn locate_call_buttons(image: &Image) -> Result<CallButtons, String> {
    let hits: Vec<usize> = functions_referencing(image, b"PrivateChannelCallButton")
        .into_iter()
        .collect();
    let [func] = hits[..] else {
        return Err(format!("call buttons not unique ({} matches)", hits.len()));
    };
    let mut callers: Vec<usize> = image
        .callers(func)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    if !(1..=2).contains(&callers.len()) {
        return Err(format!("call buttons has {} callers, not 1 or 2", callers.len()));
    }
    let (start, end) = image.function_bounds(func).ok_or("call buttons has no bounds")?;
    let mut none = Vec::new();
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size: 8, .. } = insn.op {
            let at = match state.address(mem, 0) {
                Value::Output => Some(0i64),
                Value::Offset {
                    from: Holder::Output,
                    offset,
                } => Some(offset),
                _ => None,
            };
            if let Some(offset) = at
                && state.operand(src) == Value::Constant(u64::MAX)
            {
                none.push(offset);
            }
        }
        ControlFlow::Continue(())
    });
    none.sort_unstable();
    none.dedup();
    match none[..] {
        [0, video] if video != 0 => Ok(CallButtons {
            func: start,
            video: video.unsigned_abs() as usize,
        }),
        _ => Err(format!("call buttons answers no button at {none:x?}")),
    }
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C-unwind" fn detour(out: *mut usize, client: *const c_void, channel: u64) -> *mut usize {
    let original: extern "C-unwind" fn(*mut usize, *const c_void, u64) -> *mut usize =
        unsafe { std::mem::transmute(TRAMP.load(Ordering::Acquire)) };
    let video = VIDEO.load(Ordering::Acquire);
    if !Tweak::DmCall.active() || out.is_null() || video == 0 {
        return original(out, client, channel);
    }
    unsafe {
        out.write(usize::MAX);
        out.cast::<u8>().add(video).cast::<usize>().write(usize::MAX);
    }
    out
}

pub fn install(image: &Image) -> String {
    let targets = match locate_call_buttons(image) {
        Ok(targets) => targets,
        Err(error) => return format!("call_buttons: {error}"),
    };
    #[cfg(target_arch = "x86_64")]
    {
        match unsafe { Hook::install(targets.func, detour as *const () as usize, &TRAMP) } {
            Ok(hook) => {
                std::mem::forget(hook);
                VIDEO.store(targets.video, Ordering::Release);
                READY.store(true, Ordering::Release);
                format!("call_buttons: hooked at {:#x}", targets.func - image.base)
            }
            Err(error) => format!("call_buttons: hook failed: {error}"),
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = targets;
        "call_buttons: arm64 is not supported yet".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_call_buttons() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_call_buttons(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "call_buttons");
            pins.pin("func", Some(Address(found.func - image.base)));
            pins.pin("video_offset", Some(Offset(found.video)));
        }
    }
}
