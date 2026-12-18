use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::plugin_api::tweaks::Tweak;
use crate::utils::hook::replace_direct_call;
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand, Reg, Target};

const MOST: usize = 0x30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageFade {
    pub check: usize,
    pub arrival: usize,
    pub deletion: usize,
}

static INSTANT: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

fn call_targets(image: &Image, start: usize, end: usize) -> Vec<usize> {
    ops::code(image, start, end)
        .into_iter()
        .filter_map(|insn| match insn.op {
            Op::Call(Target::Direct(target)) => Some(target),
            _ => None,
        })
        .collect()
}

fn single<T>(mut values: Vec<T>, what: &str) -> Result<T, String> {
    let count = values.len();
    match values.len() {
        1 => Ok(values.remove(0)),
        _ => Err(format!("{what} not unique ({count} matches)")),
    }
}

fn is_instant_check(image: &Image, start: usize) -> bool {
    let Some((s, e)) = image.function_bounds(start) else {
        return false;
    };
    if s != start || e - s > MOST {
        return false;
    }
    let steps = ops::code(image, s, e);
    let mut call = None;
    for (at, insn) in steps.iter().enumerate() {
        match insn.op {
            Op::Call(_) if call.is_none() => call = Some(at),
            Op::Compare {
                lhs: Operand::Mem(_), ..
            }
            | Op::Compare {
                rhs: Operand::Mem(_), ..
            }
            | Op::Call(_) => return false,
            _ => {}
        }
    }
    let Some(call) = call else {
        return false;
    };
    steps[call + 1..].iter().any(|insn| {
        matches!(
            insn.op,
            Op::Load { dst, mem, size: 1, .. } if dst == Reg(0) && mem.base == Some(Reg(0))
        )
    })
}

fn call_site(image: &Image, func: (usize, usize), target: usize, what: &str) -> Result<usize, String> {
    let steps = ops::code(image, func.0, func.1);
    let mut sites = Vec::new();
    for (at, step) in steps.iter().enumerate() {
        if !matches!(step.op, Op::Call(Target::Direct(callee)) if callee == target) {
            continue;
        }
        let hookable = match image.read(step.at, 2) {
            Some([0xE8, _]) => step.len == 5,
            Some([0xFF, 0x15]) => step.len == 6,
            _ => false,
        };
        let branches = steps[at + 1..]
            .iter()
            .take(4)
            .any(|next| matches!(next.op, Op::Branch(_)));
        if hookable && branches {
            sites.push(step.at);
        }
    }
    sites.sort_unstable();
    sites.dedup();
    single(sites, &format!("{what} instant motion call"))
}

pub fn locate_message_fade(image: &Image) -> Result<MessageFade, String> {
    if image.arm64 {
        return Err("arm64 not supported yet".to_owned());
    }
    let arrival = single(
        image.functions_in_file(b"features_ui/message_arrival.rs"),
        "MessageArrival::render",
    )?;
    let arrival_calls = call_targets(image, arrival.0, arrival.1);
    let instant = single(
        {
            let mut found: Vec<usize> = arrival_calls
                .into_iter()
                .filter(|&target| is_instant_check(image, target))
                .collect();
            found.sort_unstable();
            found.dedup();
            found
        },
        "message arrival's instant motion check",
    )?;
    let deletion = single(
        image
            .functions_in_file(b"chat/row_motion.rs")
            .into_iter()
            .filter(|&(start, end)| call_targets(image, start, end).contains(&instant))
            .collect(),
        "deleted message row render",
    )?;
    Ok(MessageFade {
        check: instant,
        arrival: call_site(image, arrival, instant, "message arrival")?,
        deletion: call_site(image, deletion, instant, "deleted message row")?,
    })
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

type CheckFn = unsafe extern "C-unwind" fn(*mut u8) -> bool;

unsafe extern "C-unwind" fn instant_detour(app: *mut u8) -> bool {
    if Tweak::NoAnimationMessageFade.active() {
        return true;
    }
    let original: CheckFn = unsafe { std::mem::transmute(INSTANT.load(Ordering::Acquire)) };
    unsafe { original(app) }
}

pub fn install(image: &Image) -> String {
    let found = match locate_message_fade(image) {
        Ok(found) => found,
        Err(error) => return format!("message_fade: {error}"),
    };
    INSTANT.store(found.check, Ordering::Release);
    let detour = instant_detour as *const () as usize;
    for (site, what) in [(found.arrival, "arrival"), (found.deletion, "deletion")] {
        if let Err(error) = replace_direct_call(image, site, found.check, detour, || Ok(())) {
            return format!("message_fade: {what} call hook failed: {error}");
        }
    }
    READY.store(true, Ordering::Release);
    format!(
        "message_fade: hooked arrival at {:#x} and deletion at {:#x}",
        found.arrival - image.base,
        found.deletion - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_fade_call_sites() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_message_fade(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "message_fade");
            pins.pin("check", Some(Address(found.check - image.base)));
            pins.pin("arrival", Some(Address(found.arrival - image.base)));
            pins.pin("deletion", Some(Address(found.deletion - image.base)));
        }
    }
}
