use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};
use serde_json::Value;

use super::locate::{functions_referencing, read_u32, x86_code};
use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::arguments::{Abi, abi};
use crate::utils::arm64::{self, Ins};
use crate::utils::image::{Image, Survivors, choose};

static SET_MIC_TEST_FN: AtomicUsize = AtomicUsize::new(0);

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn entry(image: &Image) -> Result<usize, String> {
    let target = locate_mic_loopback_tester(image)?;
    if !image.arm64 {
        crate::utils::arguments::forwards(image, target, 2).map_err(|refusal| refusal.describe("set_mic_test"))?;
    }
    Ok(target)
}

// The mic meter in voice settings also logs "mic test" but takes the app in a later argument.
pub fn locate_mic_loopback_tester(image: &Image) -> Result<usize, String> {
    choose(functions_referencing(image, b"mic test"), Survivors::One, |candidate| {
        let (start, end) = image.function_bounds(candidate).ok_or("no bounds")?;
        let passes_app = if image.arm64 {
            let mut app = BTreeSet::from([1]);
            (start..end).step_by(4).find_map(|pc| {
                let word = read_u32(image, pc)?;
                match arm64::decode(word, pc) {
                    Ins::Bl(_) | Ins::Blr(_) => return Some(app.contains(&0)),
                    Ins::MovReg { rd, rm } if app.contains(&rm) => {
                        app.insert(rd);
                    }
                    _ => app.retain(|&reg| !arm64::writes_gpr(word, reg)),
                }
                None
            })
        } else {
            let (first, second) = match abi(image) {
                Ok(Abi::Win64) => (Register::RCX, Register::RDX),
                _ => (Register::RDI, Register::RSI),
            };
            let mut app = BTreeSet::from([second]);
            x86_code(image, start, end).into_iter().find_map(|ins| {
                if ins.mnemonic() == Mnemonic::Call {
                    return Some(app.contains(&first));
                }
                if ins.op_count() > 0 && ins.op0_kind() == OpKind::Register {
                    let to = ins.op0_register().full_register();
                    if ins.mnemonic() == Mnemonic::Mov
                        && ins.op1_kind() == OpKind::Register
                        && app.contains(&ins.op1_register().full_register())
                    {
                        app.insert(to);
                    } else {
                        app.remove(&to);
                    }
                }
                None
            })
        };
        passes_app
            .is_some_and(|passes| passes)
            .then_some(candidate)
            .ok_or_else(|| format!("{:#x} does not take the app second", candidate - image.base))
    })
    .named("noise_popout::set_mic_test")
}

fn set_mic_loopback(app: *mut c_void, enabled: bool) {
    if app.is_null() {
        return;
    }
    let f_addr = SET_MIC_TEST_FN.load(Ordering::Acquire);
    if f_addr == 0 {
        return;
    }
    // SAFETY: `f_addr` is noise_popout::set_mic_test, which takes the new state and the app it runs on.
    let f: extern "C" fn(u8, *mut c_void) = unsafe { std::mem::transmute(f_addr) };
    f(u8::from(enabled), app);
}

fn register_native() {
    natives::register("setMicLoopback", |args| {
        let enabled = args[0].as_bool().ok_or("setMicLoopback expects a boolean")?;
        Ok(Value::Bool(notifications::run_on_app(move |app| {
            set_mic_loopback(app, enabled)
        })))
    });
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_mic_loopback_tester(image) {
        Ok(target) => {
            SET_MIC_TEST_FN.store(target, Ordering::Release);
            register_native();
            format!(
                "MicLoopbackTester: bound noise_popout::set_mic_test at {:#x}",
                target - image.base
            )
        }
        Err(e) => format!("MicLoopbackTester: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match entry(image) {
        Ok(target) => {
            SET_MIC_TEST_FN.store(target, Ordering::Release);
            register_native();
            format!(
                "MicLoopbackTester: bound noise_popout::set_mic_test at {:#x}",
                target - image.base
            )
        }
        Err(e) => format!("MicLoopbackTester: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_set_mic_test() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate_mic_loopback_tester(&image)
                .and_then(|target| super::super::locate::x86_entry(&image, target, 2))
                .unwrap_or_else(|error| panic!("{variable}: {error}"));
            Pins::open(&image, "mic_loopback_tester").pin("set_mic_test", Some(Address(target - image.base)));
        }
    }
}
