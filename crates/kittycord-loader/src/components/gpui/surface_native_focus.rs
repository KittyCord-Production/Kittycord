use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use std::collections::{BTreeMap, BTreeSet};

use super::locate;
use super::surface_resolver::x64_function;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::Image;

pub(super) struct Sites {
    pub(super) registration: usize,
    pub(super) tree_offset: Option<usize>,
    pub(super) draw: usize,
    focus: usize,
    active: usize,
}

impl Sites {
    #[cfg(test)]
    pub(super) fn assert_rendered_state(&self) {
        let mut window = vec![0u8; (self.focus + 8).max(self.active + 1)];
        window[self.focus..self.focus + 4].copy_from_slice(&4u32.to_ne_bytes());
        window[self.focus + 4..self.focus + 8].copy_from_slice(&27u32.to_ne_bytes());
        let read = |window: &[u8]| {
            // SAFETY: this synthetic Window contains exactly the fields the locator validated.
            unsafe { self.rendered_focus(window.as_ptr() as usize) }
        };
        assert_eq!(read(&window), None);
        window[self.active] = 1;
        assert_eq!(read(&window), Some([4, 27]));
        window[self.focus..self.focus + 4].fill(0);
        assert_eq!(read(&window), None);
    }

    pub(super) unsafe fn rendered_focus(&self, window: usize) -> Option<[u32; 2]> {
        let window = window as *const u8;
        // SAFETY: the native draw still owns Window. The locator verified the
        // key and active fields on both sides of the native frame swap.
        unsafe {
            if window.add(self.active).read() != 1 {
                return None;
            }
            let key = window.add(self.focus).cast::<[u32; 2]>().read_unaligned();
            (key[0] != 0).then_some(key)
        }
    }
}

pub(super) fn resolve(image: &Image, draw_roots: usize) -> Result<Sites, String> {
    let mut registrations = BTreeMap::<_, usize>::new();
    for owner in owners(image, "it has no element id") {
        let entry = if image.arm64 {
            arm_registration(image, owner)
        } else {
            x64_registration(image, owner).map(|entry| (entry, None))
        };
        if let Some(entry) = entry {
            *registrations.entry(entry).or_default() += 1;
        }
    }
    let mut registrations = registrations.into_iter().filter(|&(_, hits)| hits >= 3);
    let ((registration, tree_offset), _) = registrations
        .next()
        .filter(|_| registrations.next().is_none())
        .ok_or("GPUI focus registration is unavailable or ambiguous")?;

    let mut frames = owners(
        image,
        "ElementArenaScope::exit called with a different arena than was entered",
    )
    .into_iter()
    .filter_map(|draw| {
        let (focus, active) = if image.arm64 {
            let code = arm_function(image, draw)?;
            code.iter().any(|&(_, ins)| ins == Ins::Bl(draw_roots)).then_some(())?;
            arm_focus_fields(code)?
        } else {
            let code = x64_function(image, draw)?;
            code.iter()
                .any(|ins| locate::call_target(image, ins) == Some(draw_roots))
                .then_some(())?;
            x64_focus_fields(image, &code)?
        };
        Some(Sites {
            registration,
            tree_offset,
            draw,
            focus,
            active,
        })
    });
    let sites = frames
        .next()
        .filter(|_| frames.next().is_none())
        .ok_or("GPUI frame commit and rendered focus are unavailable or ambiguous")?;
    Ok(sites)
}

fn owners(image: &Image, text: &str) -> BTreeSet<usize> {
    image
        .find(text.as_bytes())
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|at| image.function_start(at))
        .collect()
}

fn x64_load(ins: &Instruction, width: usize, base: Register) -> Option<usize> {
    (matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx)
        && ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_size().size() == width)
        .then_some(ins.memory_displacement64() as usize)
}

fn x64_registration(image: &Image, owner: usize) -> Option<usize> {
    let code = x64_function(image, owner)?;
    code.get(..55.min(code.len()))?.windows(3).find_map(|ops| {
        let [handle, window, call] = ops else { return None };
        if handle.mnemonic() != Mnemonic::Lea
            || handle.op0_register() != Register::RSI
            || !matches!(
                handle.memory_base(),
                Register::RBX | Register::RBP | Register::R12 | Register::R13 | Register::R14 | Register::R15
            )
            || window.mnemonic() != Mnemonic::Mov
            || window.op0_register() != Register::RDI
        {
            return None;
        }
        let entry = locate::call_target(image, call)?;
        let native = x64_function(image, entry)?;
        native[..native.len().min(14)]
            .windows(2)
            .any(|pair| {
                x64_load(&pair[0], 4, Register::RSI) == Some(0) && x64_load(&pair[1], 4, Register::RSI) == Some(4)
            })
            .then_some(entry)
    })
}

fn arm_function(image: &Image, entry: usize) -> Option<Vec<(usize, Ins)>> {
    let (start, end) = image.function_bounds(entry)?;
    (start == entry).then_some(())?;
    locate::decode_arm64(image, start, end.checked_sub(start)?).ok()
}

fn arm_registration(image: &Image, owner: usize) -> Option<(usize, Option<usize>)> {
    let body = arm_function(image, owner)?;
    let code = body.get(..55.min(body.len()))?;
    if let Some(split) = code.windows(5).find_map(|ops| {
        let [
            (_, Ins::Mov { rd: page, imm }),
            (
                _,
                Ins::AddReg {
                    rd: 0,
                    rn: 19..=28,
                    rm,
                    sub: false,
                    flags: false,
                    extended: false,
                },
            ),
            (_, Ins::MovReg { rd: 1, rm: first }),
            (_, Ins::MovReg { rd: 2, rm: second }),
            (_, Ins::Bl(entry)),
        ] = *ops
        else {
            return None;
        };
        if page != rm || first == second || imm == 0 {
            return None;
        }
        let native = arm_function(image, entry)?;
        let key = native.iter().take(12).find_map(|&(_, op)| match op {
            Ins::MovReg {
                rd: key @ 19..=28,
                rm: 1,
            } => Some(key),
            _ => None,
        })?;
        native.iter().take(24).any(|&(_, ins)| {
            matches!(ins, Ins::StorePair { rt, rt2: 2, size: 4, mode: Addressing::Offset, simd: false, .. } if rt == key)
        }).then_some((entry, Some(usize::try_from(imm).ok()?)))
    }) {
        return Some(split);
    }
    code.windows(4).find_map(|ops| {
        let [
            (
                _,
                Ins::Add {
                    rd: 1,
                    rn: 19..=28,
                    flags: false,
                    ..
                },
            ),
            (_, Ins::MovReg { rd: 0, rm: 19..=28 }),
            ref call @ ..,
        ] = *ops
        else {
            return None;
        };
        // Newer builds leave out the app argument, which the registration never reads.
        let ([(_, Ins::MovReg { rd: 2, .. }), (_, Ins::Bl(entry))] | [(_, Ins::Bl(entry)), _]) = *call else {
            return None;
        };
        let native = arm_function(image, entry)?;
        native
            .iter()
            .take(12)
            .any(|&(_, ins)| {
                matches!(
                    ins,
                    Ins::LoadPair {
                        rn: 1,
                        offset: 0,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: false,
                        ..
                    }
                )
            })
            .then_some((entry, None))
    })
}

struct FocusRead {
    focus: usize,
    target: usize,
    active: BTreeSet<usize>,
}

fn x64_focus_fields(image: &Image, code: &[Instruction]) -> Option<(usize, usize)> {
    let reads: Vec<_> = code
        .windows(4)
        .enumerate()
        .filter_map(|(index, ops)| {
            let [generation, test, absent, key] = ops else {
                return None;
            };
            let base = generation.memory_base();
            let focus = x64_load(generation, 4, base)?;
            if generation.op0_register() != Register::EDX
                || test.mnemonic() != Mnemonic::Test
                || test.op0_register() != Register::EDX
                || test.op1_register() != Register::EDX
                || absent.mnemonic() != Mnemonic::Je
                || key.op0_register() != Register::ECX
                || x64_load(key, 4, base) != focus.checked_add(4)
            {
                return None;
            }
            let tail = &code[index + 4..];
            let (call, target) = tail
                .iter()
                .take(9)
                .enumerate()
                .find_map(|(index, ins)| Some((index, locate::call_target(image, ins)?)))?;
            let active = tail[call + 1..]
                .iter()
                .take(26)
                .filter_map(|ins| {
                    let base = ins.memory_base();
                    (!matches!(base, Register::RSP | Register::RBP | Register::RIP | Register::None))
                        .then(|| x64_load(ins, 1, base))?
                })
                .collect();
            Some(FocusRead { focus, target, active })
        })
        .collect();
    shared_fields(&reads)
}

fn arm_focus_fields(mut code: Vec<(usize, Ins)>) -> Option<(usize, usize)> {
    for at in 0..code.len() {
        if let Ins::LoadIndexed {
            rt,
            rn,
            rm,
            size,
            simd: false,
        } = code[at].1
            && let Some(offset) = code[at.saturating_sub(2)..at]
                .iter()
                .rev()
                .find_map(|&(_, ins)| match ins {
                    Ins::Mov { rd, imm } if rd == rm => i64::try_from(imm).ok(),
                    _ => None,
                })
        {
            code[at].1 = Ins::Load {
                rt,
                rn,
                offset,
                size,
                mode: Addressing::Offset,
                simd: false,
            };
        }
    }
    let reads: Vec<_> = code
        .windows(3)
        .enumerate()
        .filter_map(|(index, ops)| {
            let [
                (
                    _,
                    Ins::Load {
                        rt: 1,
                        rn: base,
                        offset: generation,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
                (
                    _,
                    Ins::Cbz {
                        rt: 1, nonzero: false, ..
                    },
                ),
                (
                    _,
                    Ins::Load {
                        rt: 2,
                        rn: window,
                        offset: key,
                        size: 4,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
            ] = *ops
            else {
                return None;
            };
            // LLVM can form the first field's address separately while loading
            // the second word through Window itself.
            let focus = if base == window {
                usize::try_from(generation).ok()?
            } else {
                let (
                    _,
                    Ins::Add {
                        rd,
                        rn,
                        imm,
                        flags: false,
                    },
                ) = *code.get(index.checked_sub(1)?)?
                else {
                    return None;
                };
                if rd != base || rn != window || generation != 0 {
                    return None;
                }
                usize::try_from(imm).ok()?
            };
            if usize::try_from(key).ok() != focus.checked_add(4) {
                return None;
            }
            let tail = &code[index + 3..];
            let (call, target) = tail
                .iter()
                .take(6)
                .enumerate()
                .find_map(|(index, &(_, ins))| match ins {
                    Ins::Bl(target) => Some((index, target)),
                    _ => None,
                })?;
            let active = tail[call + 1..]
                .iter()
                .take(18)
                .filter_map(|&(_, ins)| match ins {
                    Ins::Load {
                        rn,
                        offset,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                        ..
                    } if rn == window => usize::try_from(offset).ok(),
                    _ => None,
                })
                .collect();
            Some(FocusRead { focus, target, active })
        })
        .collect();
    shared_fields(&reads)
}

fn shared_fields(reads: &[FocusRead]) -> Option<(usize, usize)> {
    // The same guarded focus-path lookup runs before and after GPUI moves the
    // next frame into the rendered frame.
    let mut pairs = BTreeSet::new();
    for (index, before) in reads.iter().enumerate() {
        for after in &reads[index + 1..] {
            if before.focus == after.focus && before.target == after.target {
                pairs.extend(
                    before
                        .active
                        .intersection(&after.active)
                        .map(|&active| (before.focus, active)),
                );
            }
        }
    }
    pairs.pop_first().filter(|_| pairs.is_empty())
}
