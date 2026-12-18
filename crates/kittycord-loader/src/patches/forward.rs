use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::utils::flow::{self, Holder, State, Value};
use crate::utils::image::Image;
use crate::utils::ops::{self, Cond, Insn, Op, Target};

const TOAST: &[u8] = b"Message forwarded!";
const MOST: usize = 0x80;
const REACH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardPatch {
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

fn string_loads(image: &Image, needle: &[u8]) -> Vec<usize> {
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
            out.extend(
                loads
                    .into_iter()
                    .filter(|&(_, target)| target == closest)
                    .map(|(site, _)| site),
            );
        }
    }
    out
}

fn dialog_functions(image: &Image) -> Vec<usize> {
    let mut loaders: Vec<usize> = string_loads(image, TOAST)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    loaders.sort_unstable();
    loaders.dedup();
    let mut dialogs = loaders.clone();
    for loader in loaders {
        for site in image.callers(loader) {
            if let Some(start) = image.function_start(site) {
                dialogs.push(start);
            }
        }
    }
    dialogs.sort_unstable();
    dialogs.dedup();
    dialogs
}

fn through_outlined(image: &Image, target: usize) -> Option<usize> {
    if !image.arm64 {
        return Some(target);
    }
    let (start, end) = image.function_bounds(target)?;
    if start != target || end - start > 48 * 4 {
        return Some(target);
    }
    let steps = ops::code(image, start, end);
    let Some(end_at) = steps
        .iter()
        .position(|step| matches!(step.op, Op::Jump(_) | Op::Return | Op::Call(_) | Op::Branch(_)))
    else {
        return Some(target);
    };
    if steps
        .iter()
        .take(end_at)
        .any(|step| matches!(step.op, Op::Move { dst, src } if dst.0 == 29 && src.0 == 31))
    {
        return Some(target);
    }
    match steps[end_at].op {
        Op::Jump(Target::Direct(tail)) if tail != target => Some(tail),
        Op::Return => None,
        _ => Some(target),
    }
}

fn callees(image: &Image, start: usize, end: usize) -> Vec<usize> {
    ops::code(image, start, end)
        .into_iter()
        .filter_map(|step| match step.op {
            Op::Call(Target::Direct(target)) => Some(target),
            Op::Jump(Target::Direct(target)) if !(start..end).contains(&target) => Some(target),
            _ => None,
        })
        .filter_map(|target| through_outlined(image, target))
        .collect()
}

fn states(image: &Image, start: usize, end: usize) -> Vec<(Insn, State)> {
    let mut out = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        out.push((*insn, state.clone()));
        ControlFlow::Continue(())
    });
    out
}

fn tested_len(state: &State, insn: &Insn) -> Option<i64> {
    let test = state.test(insn)?;
    if test.size != 8 || test.and {
        return None;
    }
    let constant = |value: Value| matches!(value, Value::Constant(1));
    match (test.lhs, test.rhs) {
        (
            Value::Loaded {
                from: Holder::Argument(0),
                offset,
                ..
            },
            rhs,
        ) if constant(rhs) => Some(offset),
        (
            lhs,
            Value::Loaded {
                from: Holder::Argument(0),
                offset,
                ..
            },
        ) if constant(lhs) => Some(offset),
        _ => None,
    }
}

fn opens_channel(image: &Image, target: usize) -> bool {
    let Some((start, end)) = image.function_bounds(target) else {
        return false;
    };
    if start != target || end - start > MOST {
        return false;
    }
    let steps = states(image, start, end);
    let Some(len) = steps.iter().find_map(|(insn, state)| match insn.op {
        Op::Branch(_) => tested_len(state, insn),
        _ => None,
    }) else {
        return false;
    };
    if len < 8 {
        return false;
    }
    let reads_ptr = steps.iter().any(|(insn, state)| match insn.op {
        Op::Load { mem, size: 8, .. } => matches!(
            state.load(mem, 0, 8),
            Value::Loaded {
                from: Holder::Argument(0),
                offset,
                size: 8,
            } if offset == len - 8
        ),
        _ => false,
    });
    let offsets_dialog = steps.iter().any(|(insn, state)| match insn.op {
        Op::Add { src, imm, .. } if imm > 0 => state.value(src) == Value::Argument(0),
        _ => false,
    });
    reads_ptr && offsets_dialog
}

fn entry_patch(image: &Image, site: usize) -> Result<ForwardPatch, String> {
    let patched = if image.arm64 {
        if site & 3 != 0 {
            return Err(format!("forward switch at {site:#x} is unaligned"));
        }
        0xD65F_03C0_u32.to_le_bytes()
    } else {
        [0xC3, 0, 0, 0]
    };
    Ok(ForwardPatch {
        site,
        len: if image.arm64 { 4 } else { 1 },
        patched,
    })
}

fn inlined_switch(image: &Image, dialogs: &[usize]) -> Result<ForwardPatch, String> {
    let mut skips: Vec<(usize, usize)> = Vec::new();
    for &dialog in dialogs {
        let Some((start, end)) = image.function_bounds(dialog) else {
            continue;
        };
        if start != dialog {
            continue;
        }
        let steps = states(image, start, end);
        for (index, (insn, state)) in steps.iter().enumerate() {
            let Op::Branch(target) = insn.op else {
                continue;
            };
            let Some(test) = state.test(insn) else {
                continue;
            };
            if test.cond != Cond::NotEqual || test.size != 8 || test.and {
                continue;
            }
            let constant = |value: Value| matches!(value, Value::Constant(1));
            let len = match (test.lhs, test.rhs) {
                (
                    Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        ..
                    },
                    rhs,
                ) if constant(rhs) => offset,
                (
                    lhs,
                    Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        ..
                    },
                ) if constant(lhs) => offset,
                _ => continue,
            };
            if len < 8 {
                continue;
            }
            let after = index + 1..steps.len().min(index + 1 + REACH);
            let mut tail = after.clone();
            let reads_ptr = after.clone().any(|at| {
                let (step, state) = &steps[at];
                match step.op {
                    Op::Load { mem, size: 8, .. } => matches!(
                        state.load(mem, 0, 8),
                        Value::Loaded {
                            from: Holder::Argument(0),
                            offset,
                            size: 8,
                        } if offset == len - 8
                    ),
                    _ => false,
                }
            });
            let offsets_dialog = tail.any(|at| {
                let (step, state) = &steps[at];
                match step.op {
                    Op::Add { src, imm, .. } if imm > 0 => state.value(src) == Value::Argument(0),
                    _ => false,
                }
            });
            if reads_ptr && offsets_dialog {
                skips.push((insn.at, target));
            }
        }
    }
    skips.sort_unstable();
    skips.dedup();
    let [(site, target)] = skips[..] else {
        return Err(format!("forward channel switch matched {} times", skips.len()));
    };
    if image.arm64 {
        if site & 3 != 0 {
            return Err(format!("forward switch branch at {site:#x} is unaligned"));
        }
        return match image.read(site, 4).and_then(|bytes| <[u8; 4]>::try_from(bytes).ok()) {
            Some(word) => {
                let decoded = crate::utils::arm64::decode(u32::from_le_bytes(word), site);
                match decoded {
                    crate::utils::arm64::Ins::BCond { cond: 1, .. } => {
                        let jump = crate::utils::arm64::encode_b(site, target)
                            .ok_or_else(|| format!("forward switch branch at {site:#x} out of B range"))?;
                        Ok(ForwardPatch {
                            site,
                            len: 4,
                            patched: jump.to_le_bytes(),
                        })
                    }
                    _ => Err(format!("forward switch branch at {site:#x} is no b.ne")),
                }
            }
            None => Err(format!("forward switch branch at {site:#x} is unmapped")),
        };
    }
    match image.read(site, 2) {
        Some([0x75, _]) => Ok(ForwardPatch {
            site,
            len: 1,
            patched: [0xEB, 0, 0, 0],
        }),
        Some([0x0F, 0x85]) if site % 8 != 7 => Ok(ForwardPatch {
            site,
            len: 2,
            patched: [0x90, 0xE9, 0, 0],
        }),
        _ => Err(format!("forward switch branch at {site:#x} is no patchable jne")),
    }
}

pub fn locate_forward(image: &Image) -> Result<ForwardPatch, String> {
    let dialogs = dialog_functions(image);
    if dialogs.is_empty() {
        return Err("forward dialog not found".to_owned());
    }
    let mut switches = BTreeSet::new();
    for &dialog in &dialogs {
        let Some((start, end)) = image.function_bounds(dialog) else {
            continue;
        };
        if start != dialog {
            continue;
        }
        for target in callees(image, start, end) {
            if opens_channel(image, target) {
                switches.insert(target);
            }
        }
    }
    let switches: Vec<usize> = switches.into_iter().collect();
    match switches[..] {
        [] => inlined_switch(image, &dialogs),
        [only] => entry_patch(image, only),
        ref all => Err(format!("forward channel switch not unique ({} matches)", all.len())),
    }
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
    let target = match locate_forward(image) {
        Ok(target) => target,
        Err(error) => return format!("forward: {error}"),
    };
    let Some(original) = image.read(target.site, usize::from(target.len)).map(<[u8]>::to_vec) else {
        return format!("forward: {:#x} is outside the image", target.site);
    };
    *PATCH.lock().unwrap_or_else(|error| error.into_inner()) = Some(StoredPatch {
        site: target.site,
        original,
        patched: target.patched[..usize::from(target.len)].to_vec(),
    });
    READY.store(true, Ordering::Release);
    format!("forward: patched the switch at {:#x}", target.site - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_forward_switch() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = locate_forward(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "forward");
            pins.pin("site", Some(Address(found.site - image.base)));
        }
    }
}
