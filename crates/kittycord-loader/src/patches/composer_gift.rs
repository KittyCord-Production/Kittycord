use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::utils::flow::{self, State, Value};
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand, Target};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerGift {
    pub site: usize,
    pub len: u8,
    pub patched: [u8; 4],
}

struct StoredPatch {
    site: usize,
    original: Vec<u8>,
    patched: Vec<u8>,
}

static PATCH: Mutex<Option<StoredPatch>> = Mutex::new(None);
static READY: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);

fn string_loads(image: &Image, needle: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for hit in image.find(needle) {
        let mut loads: Vec<(usize, usize)> = image.lea_refs(hit).into_iter().map(|site| (site, hit)).collect();
        if loads.is_empty() {
            for addr in hit.saturating_sub(512)..hit {
                for site in image.lea_refs(addr) {
                    loads.push((site, addr));
                }
            }
        }
        if let Some(closest) = loads.iter().map(|&(_, target)| target).max() {
            out.extend(loads.into_iter().filter(|&(_, target)| target == closest));
        }
    }
    out
}

fn single<T>(mut values: Vec<T>, what: &str) -> Result<T, String> {
    let count = values.len();
    match values.len() {
        1 => Ok(values.remove(0)),
        _ => Err(format!("{what} not unique ({count} matches)")),
    }
}

fn none_store(steps: &[crate::utils::ops::Insn], states: &[Option<State>], after: usize) -> Result<usize, String> {
    const RELOADS: usize = 3;
    let end = steps
        .iter()
        .position(|step| step.at + step.len == after)
        .ok_or_else(|| format!("gift button jumps to {after:#x}, between steps"))?;
    let allowed = |later: usize| match steps[later].op {
        Op::Load { .. } | Op::Immediate { .. } => true,
        Op::Store {
            src: Operand::Reg(_),
            mem,
            ..
        } => mem.base.is_some_and(|base| {
            states[later]
                .as_ref()
                .is_some_and(|state| matches!(state.value(base), Value::Stack(_)))
        }),
        _ => false,
    };
    let pick = (end.saturating_sub(RELOADS)..=end)
        .rev()
        .take_while(|&index| index == end || (index + 1..=end).all(allowed))
        .find(|&index| {
            let Op::Store { src, mem, size: 8, .. } = steps[index].op else {
                return false;
            };
            let Some(state) = states[index].as_ref() else {
                return false;
            };
            state.operand(src) == Value::Constant(0)
                && mem
                    .base
                    .is_some_and(|base| matches!(state.value(base), Value::Stack(_)))
        })
        .ok_or_else(|| format!("gift button jumps to {after:#x}, after no None store"))?;
    Ok(steps[pick].at)
}

pub fn locate_composer_gift(image: &Image) -> Result<ComposerGift, String> {
    const BLOCK: usize = 128;
    const SKIP: usize = 0x20;
    const GAP: usize = 6;
    let ids: Vec<usize> = string_loads(image, b"gift-button.wrap")
        .into_iter()
        .map(|(site, _)| site)
        .collect();
    let id = single(ids, "gift button id")?;
    let (start, end) = image.function_bounds(id).ok_or("gift button has no function bounds")?;
    let steps = ops::code(image, start, end);
    let index: HashMap<usize, usize> = steps.iter().enumerate().map(|(i, step)| (step.at, i)).collect();
    let mut states: Vec<Option<State>> = vec![None; steps.len()];
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Some(&i) = index.get(&insn.at) {
            states[i] = Some(state.clone());
        }
        ControlFlow::Continue(())
    });
    let at = steps
        .iter()
        .position(|step| step.at == id)
        .ok_or("gift button id not decoded")?;
    let stores_one = |index: usize| {
        let Op::Store { src, size: 8, .. } = steps[index].op else {
            return false;
        };
        states[index]
            .as_ref()
            .is_some_and(|state| state.operand(src) == Value::Constant(1))
    };
    let limit = steps.len().min(at + BLOCK);
    let after = (at..limit.saturating_sub(1))
        .find_map(|index| {
            let next = steps[index + 1..]
                .iter()
                .take(GAP)
                .find(|step| matches!(step.op, Op::Jump(_) | Op::Call(_) | Op::Branch(_)))?;
            match next.op {
                Op::Jump(Target::Direct(after)) if stores_one(index) => Some(after),
                _ => None,
            }
        })
        .ok_or("gift button stores no Some")?;
    let none = none_store(&steps, &states, after)?;
    let skips = |target: usize| (none.saturating_sub(SKIP)..=none).contains(&target);
    let first = steps
        .iter()
        .take_while(|step| step.at < none)
        .position(|step| matches!(step.op, Op::Branch(target) if skips(target)))
        .ok_or_else(|| format!("no branch skips the gift button before {none:#x}"))?;
    let Op::Branch(target) = steps[first].op else {
        return Err("the gift button skip is no branch".to_owned());
    };
    let site = steps[first].at;
    if !image.arm64 {
        let patchable = |at: usize| image.read(at, 2) == Some(&[0x0F, 0x85][..]) && at % 8 != 7;
        let in_block = |step: &&crate::utils::ops::Insn| !match step.op {
            Op::Branch(to) | Op::Jump(Target::Direct(to)) => to != target,
            Op::Call(_) | Op::Return => true,
            _ => false,
        };
        let jne = steps[first..]
            .iter()
            .take_while(in_block)
            .filter(|step| matches!(step.op, Op::Branch(to) if to == target))
            .map(|step| step.at)
            .find(|&at| patchable(at))
            .ok_or_else(|| format!("the gift button branch at {site:#x} is no patchable jne"))?;
        return Ok(ComposerGift {
            site: jne,
            len: 2,
            patched: [0x90, 0xE9, 0, 0],
        });
    }
    let jump = crate::utils::arm64::encode_b(site, target)
        .ok_or_else(|| format!("gift button branch at {site:#x} out of B range"))?;
    Ok(ComposerGift {
        site,
        len: 4,
        patched: jump.to_le_bytes(),
    })
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire)
}

pub fn set(on: bool) {
    if ON.swap(on, Ordering::AcqRel) == on {
        return;
    }
    let bytes = {
        let stored = PATCH.lock().unwrap_or_else(|error| error.into_inner());
        let Some(patch) = stored.as_ref() else {
            return;
        };
        (
            patch.site,
            if on {
                patch.patched.clone()
            } else {
                patch.original.clone()
            },
        )
    };
    let _ = unsafe { crate::utils::sys::write_code(bytes.0, &bytes.1) };
}

pub fn install(image: &Image) -> String {
    let target = match locate_composer_gift(image) {
        Ok(target) => target,
        Err(error) => return format!("composer_gift: {error}"),
    };
    let Some(original) = image
        .read(target.site, usize::from(target.len))
        .map(|bytes| bytes.to_vec())
    else {
        return format!("composer_gift: {:#x} is outside the image", target.site);
    };
    *PATCH.lock().unwrap_or_else(|error| error.into_inner()) = Some(StoredPatch {
        site: target.site,
        original,
        patched: target.patched[..usize::from(target.len)].to_vec(),
    });
    READY.store(true, Ordering::Release);
    format!(
        "composer_gift: patched the gift branch at {:#x}",
        target.site - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_gift_button_branch() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate_composer_gift(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "composer_gift");
            pins.pin("branch", Some(Address(target.site - image.base)));
        }
    }
}
