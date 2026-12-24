use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use std::collections::BTreeSet;

use super::{locate, surface_resolver::x64_function};
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::Image;

mod lookup;
pub(super) mod transform;

pub(super) struct Records {
    storage: usize,
    stride: usize,
    lookup: usize,
    rendered: usize,
    reuse_prepaint: usize,
}

impl Records {
    pub(super) fn resolve(image: &Image) -> Result<Self, &'static str> {
        let window = |column| {
            locate::gpui_functions_at_column(image, "window.rs", column)
                .into_iter()
                .map(|(start, _)| start)
                .collect::<BTreeSet<_>>()
        };
        let before = window(41);
        let after = window(56);
        let win64 = locate::abi(image).0[0] == Register::RCX;
        let mut vectors = before.intersection(&after).filter_map(|&entry| {
            let (storage, stride) = if image.arm64 {
                arm_vector(image, &arm_function(image, entry)?)
            } else {
                let code = x64_function(image, entry)?;
                if win64 {
                    x64_windows_vector(image, &code)
                } else {
                    x64_vector(&code)
                }
            }?;
            Some((storage, stride, entry))
        });
        let (storage, stride, reuse_prepaint) = vectors
            .next()
            .filter(|_| vectors.next().is_none())
            .ok_or("GPUI rendered hitbox vector unavailable")?;
        if storage < size_of::<usize>() || stride < size_of::<usize>() + size_of::<[f32; 4]>() {
            return Err("invalid GPUI hitbox layout");
        }
        let (lookup, rendered) =
            lookup::find(image, storage).ok_or("GPUI hit testing does not use the rendered vector")?;
        Ok(Self {
            storage,
            stride,
            lookup,
            rendered,
            reuse_prepaint,
        })
    }

    unsafe fn entries(&self, window: usize) -> Option<impl Iterator<Item = *const u8> + use<>> {
        if window == 0 {
            return None;
        }
        let window = window as *const u8;
        let stride = self.stride;
        // SAFETY: the caller borrows the rendered Window and the locator checks
        // the pointer, length and element stride of the vector cloned by GPUI.
        unsafe {
            let storage = window.add(self.storage).cast::<usize>();
            let length = storage.add(1).read_unaligned();
            let capacity = storage.sub(1).read_unaligned();
            let records = storage.read_unaligned() as *const u8;
            if length > capacity || length > isize::MAX as usize / stride || records.is_null() {
                return None;
            }
            Some((0..length).map(move |index| records.add(index * stride)))
        }
    }

    #[cfg(windows)]
    pub(super) unsafe fn bounds(&self, window: usize) -> Option<impl Iterator<Item = (usize, [f32; 4])> + use<>> {
        // SAFETY: a live hitbox starts with the identifier and bounds copied by GPUI.
        Some(unsafe { self.entries(window)? }.map(|record| unsafe {
            let id = record.cast::<usize>().read_unaligned();
            let bounds = record.add(size_of::<usize>()).cast::<[f32; 4]>().read_unaligned();
            (id, bounds)
        }))
    }
}

pub(super) fn cached_div_functions(image: &Image) -> BTreeSet<usize> {
    let owners = |column| {
        image
            .functions_at_column(b"elements/div/discord_cached_views.rs", column)
            .into_iter()
            .map(|(start, _)| start)
            .collect::<BTreeSet<_>>()
    };
    let mut functions = &owners(28) & &owners(35);
    let mut frontier = functions.clone();
    for _ in 0..2 {
        frontier = frontier
            .into_iter()
            .flat_map(|entry| image.call_refs(entry))
            .filter_map(|site| image.function_start(site))
            .filter(|caller| functions.insert(*caller))
            .collect();
    }
    functions
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) struct Layout {
    records: Records,
    tag: usize,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
impl Layout {
    pub(super) fn resolve(image: &Image) -> Result<Self, &'static str> {
        let records = Records::resolve(image)?;
        let tags: BTreeSet<_> = cached_div_functions(image)
            .into_iter()
            .filter_map(|entry| {
                if image.arm64 {
                    arm_tag(&arm_function(image, entry)?)
                } else {
                    x64_tag(&x64_function(image, entry)?)
                }
            })
            .collect();
        let mut tags = tags.into_iter();
        let tag = tags
            .next()
            .filter(|_| tags.next().is_none())
            .ok_or("GPUI Div hitbox discriminator unavailable")?;
        Ok(Self { records, tag })
    }

    pub(super) unsafe fn hitbox(&self, result: *const u8) -> Option<usize> {
        if result.is_null() {
            return None;
        }
        // SAFETY: the caller still owns the native prepaint result. Both
        // cached prepaint branches write the checked discriminator.
        unsafe { (result.add(self.tag).read() != u8::MAX).then(|| result.cast::<usize>().read_unaligned()) }
    }

    pub(super) unsafe fn live_ids(&self, window: usize) -> Option<impl Iterator<Item = usize>> {
        // SAFETY: the caller borrows the rendered Window and its live hitboxes.
        Some(unsafe { self.records.entries(window)? }.map(|record| unsafe { record.cast::<usize>().read_unaligned() }))
    }
}

fn x64_load(ins: &Instruction, base: Register, width: usize) -> Option<usize> {
    (ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_size().size() == width)
        .then_some(ins.memory_displacement64() as usize)
}

fn x64_windows_vector(image: &Image, code: &[Instruction]) -> Option<(usize, usize)> {
    let window = code
        .iter()
        .take(20)
        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == Register::RDX)?
        .op0_register();
    let slot = |ins: &Instruction| {
        (ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == window
            && ins.memory_index() == Register::None
            && ins.memory_size().size() == size_of::<usize>())
        .then_some(ins.memory_displacement64() as usize)
    };
    let mut matches = code.iter().enumerate().filter_map(|(at, pointer)| {
        let storage = slot(pointer)?;
        let address = pointer.op0_register();
        let before = &code[at.saturating_sub(12)..at];
        let scale = before
            .iter()
            .rposition(|ins| ins.mnemonic() == Mnemonic::Shl && ins.op0_register() == address)?;
        let index = before[..scale]
            .iter()
            .rfind(|ins| ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == address)?;
        let stride = (1 + index.memory_index_scale() as usize).checked_shl(u32::from(before[scale].immediate8()))?;
        let length = before
            .iter()
            .find(|ins| ins.mnemonic() == Mnemonic::Mov && slot(ins) == storage.checked_add(size_of::<usize>()))?
            .op0_register();
        let tail = &code[at + 1..];
        (pointer.mnemonic() == Mnemonic::Add
            && index.memory_base() == index.memory_index()
            && index.memory_displacement64() == 0
            && storage >= size_of::<usize>()
            && stride >= size_of::<usize>() + size_of::<[f32; 4]>()
            && before.windows(2).any(|pair| {
                let [check, past_end] = pair else { return false };
                check.mnemonic() == Mnemonic::Cmp
                    && check.op1_register() == length
                    && past_end.mnemonic() == Mnemonic::Ja
            })
            && tail.iter().take(56).enumerate().any(|(copy, id)| {
                id.mnemonic() == Mnemonic::Mov
                    && id.op1_kind() == OpKind::Memory
                    && id.memory_base() == address
                    && id.memory_index() != Register::None
                    && id.memory_displacement64() == 0
                    && id.memory_size().size() == size_of::<usize>()
                    && tail[copy + 1..].iter().take(4).any(|rect| {
                        rect.mnemonic() == Mnemonic::Movups
                            && rect.op1_kind() == OpKind::Memory
                            && rect.memory_base() == address
                            && rect.memory_index() == id.memory_index()
                            && rect.memory_displacement64() == size_of::<usize>() as u64
                    })
            }))
        .then_some((storage, stride))
    });
    let first = matches.next()?;
    let Some(second) = matches.next() else {
        return Some(first);
    };
    let mut matches = [first, second]
        .into_iter()
        .chain(matches)
        .filter(|&(storage, _)| lookup::find(image, storage).is_some());
    let layout = matches.next()?;
    matches.next().is_none().then_some(layout)
}

fn x64_vector(code: &[Instruction]) -> Option<(usize, usize)> {
    let window = code
        .iter()
        .take(20)
        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == Register::RSI)?
        .op0_register();
    let mut vectors = code.windows(7).enumerate().filter_map(|(at, ops)| {
        let [length, end, load_index, subtract, reversed, check, past_end] = ops else {
            return None;
        };
        let length_offset = x64_load(length, window, 8)?;
        let start = subtract.op1_register();
        if x64_load(load_index, Register::RSP, size_of::<usize>()).is_none()
            || load_index.op0_register() != start
            || subtract.mnemonic() != Mnemonic::Sub
            || end.mnemonic() != Mnemonic::Mov
            || subtract.op0_register() != end.op0_register()
            || reversed.mnemonic() != Mnemonic::Jb
            || check.mnemonic() != Mnemonic::Cmp
            || check.op0_register() != end.op1_register()
            || check.op1_register() != length.op0_register()
            || past_end.mnemonic() != Mnemonic::Ja
            || reversed.near_branch_target() != past_end.near_branch_target()
        {
            return None;
        }
        let tail = &code[at + 7..];
        let [scale, shift, pointer, ..] = tail else {
            return None;
        };
        let index = scale.op0_register();
        let storage = x64_load(pointer, window, size_of::<usize>())?;
        if scale.mnemonic() != Mnemonic::Lea
            || scale.memory_base() != start
            || scale.memory_index() != start
            || scale.memory_index_scale() != 2
            || scale.memory_displacement64() != 0
            || shift.mnemonic() != Mnemonic::Shl
            || shift.op0_register() != index
            || shift.immediate8() != 4
            || pointer.mnemonic() != Mnemonic::Add
            || pointer.op0_register() != index
            || storage.checked_add(size_of::<usize>()) != Some(length_offset)
        {
            return None;
        }
        tail.windows(8)
            .take(43)
            .any(|copy| {
                let [id, behavior, _, bounds, _, mask, _, _] = copy else {
                    return false;
                };
                let cursor = id.memory_index();
                let reads = |ins: &Instruction, field| {
                    ins.op1_kind() == OpKind::Memory
                        && ins.memory_base() == index
                        && ins.memory_index() == cursor
                        && cursor != Register::None
                        && ins.memory_displacement64() == field
                };
                id.mnemonic() == Mnemonic::Mov
                    && reads(id, 0)
                    && id.memory_size().size() == size_of::<usize>()
                    && behavior.mnemonic() == Mnemonic::Movzx
                    && reads(behavior, 40)
                    && behavior.memory_size().size() == 1
                    && bounds.mnemonic() == Mnemonic::Movups
                    && reads(bounds, 8)
                    && mask.mnemonic() == Mnemonic::Movups
                    && reads(mask, 24)
            })
            .then_some((storage, 48))
    });
    vectors.next().filter(|_| vectors.next().is_none())
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn x64_tag(code: &[Instruction]) -> Option<usize> {
    let output = code
        .iter()
        .take(24)
        .find(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == Register::RSP
                && ins.op1_register() == Register::RDI
        })?
        .memory_displacement64() as usize;
    let copies: Vec<_> = code
        .windows(3)
        .enumerate()
        .filter_map(|(at, ops)| {
            let [head, read, write] = ops else { return None };
            let receiver = head.memory_base();
            let source = x64_load(read, Register::RSP, 1)?;
            if head.mnemonic() != Mnemonic::Movups
                || head.op0_kind() != OpKind::Memory
                || head.memory_displacement64() != 0
                || read.mnemonic() != Mnemonic::Movzx
                || write.mnemonic() != Mnemonic::Mov
                || write.op0_kind() != OpKind::Memory
                || write.memory_base() != receiver
                || write.memory_size().size() != 1
                || read.op0_register().full_register() != write.op1_register().full_register()
                || !code[at.saturating_sub(10)..at]
                    .iter()
                    .any(|ins| x64_load(ins, Register::RSP, 8) == Some(output) && ins.op0_register() == receiver)
            {
                return None;
            }
            code.iter()
                .any(|ins| {
                    ins.mnemonic() == Mnemonic::Cmp
                        && ins.op0_kind() == OpKind::Memory
                        && ins.memory_base() == Register::RSP
                        && ins.memory_displacement64() as usize == source
                        && ins.op1_kind() == OpKind::Immediate8
                        && ins.immediate8() == u8::MAX
                })
                .then_some(write.memory_displacement64() as usize)
        })
        .collect();
    let &[first, second] = copies.as_slice() else {
        return None;
    };
    (first == second && first >= 8).then_some(first)
}

fn arm_function(image: &Image, entry: usize) -> Option<Vec<(usize, Ins)>> {
    let (start, end) = image.function_bounds(entry)?;
    (start == entry).then_some(())?;
    locate::decode_arm64(image, start, end.checked_sub(start)?).ok()
}

fn arm_vector(image: &Image, code: &[(usize, Ins)]) -> Option<(usize, usize)> {
    let window = code.iter().take(20).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 1,
        } => Some(rd),
        _ => None,
    })?;
    let mut vectors = code.windows(5).enumerate().filter_map(|(at, ops)| {
        let [
            (
                _,
                Ins::Load {
                    rt: length,
                    rn,
                    offset: len,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                _,
                Ins::AddReg {
                    rn: end,
                    rm: start,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (
                _,
                Ins::BCond {
                    cond: 3,
                    target: reversed,
                },
            ),
            (
                _,
                Ins::AddReg {
                    rd: 31,
                    rn: end_check,
                    rm: len_check,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (
                _,
                Ins::BCond {
                    cond: 8,
                    target: past_end,
                },
            ),
        ] = *ops
        else {
            return None;
        };
        if rn != window || end != end_check || length != len_check || reversed != past_end {
            return None;
        }
        let tail = &code[at + 5..];
        let (data, storage) = tail.iter().take(8).find_map(|&(_, ins)| match ins {
            Ins::Load {
                rt,
                rn,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rn == window && offset.checked_add(8) == Some(len) => Some((rt, usize::try_from(offset).ok()?)),
            _ => None,
        })?;
        let (index, source) = tail.windows(2).take(20).enumerate().find_map(|(index, ops)| {
            let [(_, Ins::Mov { rd, imm: 48 }), (at, _)] = *ops else {
                return None;
            };
            let instruction = u32::from_le_bytes(image.read(at, 4)?.try_into().ok()?);
            // MADD source, start, stride, rendered_hitboxes
            if instruction & 0xffe0_8000 != 0x9b00_0000
                || (instruction >> 16) & 31 != u32::from(rd)
                || (instruction >> 10) & 31 != u32::from(data)
                || (instruction >> 5) & 31 != u32::from(start)
            {
                return None;
            }
            Some((index + 2, (instruction & 31) as u8))
        })?;
        tail.get(index..)?
            .windows(11)
            .take(6)
            .any(|copy| arm_hitbox_copy(copy, source))
            .then_some((storage, 48))
    });
    vectors.next().filter(|_| vectors.next().is_none())
}

fn arm_hitbox_copy(copy: &[(usize, Ins)], source: u8) -> bool {
    let [address, id, behavior, _, _, bounds, _, mask, _, _, step] = copy else {
        return false;
    };
    let Ins::AddReg {
        rd: record,
        rn,
        sub: false,
        flags: false,
        ..
    } = address.1
    else {
        return false;
    };
    let reads = |ins: Ins, field, width, vector| {
        matches!(ins, Ins::Load { rn, offset, size, simd, mode: Addressing::Offset, .. }
            if rn == record && offset == field && size == width && simd == vector)
    };
    rn == source
        && reads(id.1, 0, 8, false)
        && reads(behavior.1, 40, 1, false)
        && reads(bounds.1, 8, 16, true)
        && reads(mask.1, 24, 16, true)
        && matches!(step.1, Ins::Add { rd, rn, imm: 48, flags: false } if rd == rn)
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn arm_tag(code: &[(usize, Ins)]) -> Option<usize> {
    let out = code.iter().take(24).find_map(|&(_, ins)| match ins {
        Ins::MovReg {
            rd: rd @ 19..=28,
            rm: 0,
        } => Some(rd),
        _ => None,
    })?;
    let copies: Vec<_> = code
        .windows(4)
        .filter_map(|ops| {
            let [
                (
                    _,
                    Ins::StorePair {
                        rn,
                        offset: 0,
                        size: 16,
                        mode: Addressing::Offset,
                        simd: true,
                        ..
                    },
                ),
                (
                    _,
                    Ins::Load {
                        rt,
                        size: 8,
                        simd: false,
                        ..
                    },
                ),
                (
                    _,
                    Ins::Store {
                        rt: stored,
                        rn: end,
                        offset: 32,
                        size: 8,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
                (
                    _,
                    Ins::Store {
                        rt: tag,
                        rn: receiver,
                        offset: field,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
            ] = *ops
            else {
                return None;
            };
            (rn == out
                && end == out
                && receiver == out
                && rt == stored
                && code.iter().any(|&(_, ins)| {
                    matches!(ins,
                        Ins::Add { rd: 31, rn, imm: -255, flags: true } if rn == tag
                    )
                }))
            .then(|| usize::try_from(field).ok())?
        })
        .collect();
    let &[first, second] = copies.as_slice() else {
        return None;
    };
    (first == second && first >= 8).then_some(first)
}

#[test]
fn surface_targets_use_the_full_hitbox_stride_on_current_canary() {
    for (fixture, expected_stride) in [
        ("KITTYCORD_TEST_PE", 48),
        ("KITTYCORD_TEST_ELF", 48),
        ("KITTYCORD_TEST_MACHO", 48),
    ] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let records = Records::resolve(&image).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(records.stride, expected_stride, "{fixture}");
        crate::utils::pins::Pins::open(&image, "surface.records")
            .pin("storage_offset", crate::utils::pins::Offset(records.storage));
        let mut hits = vec![0usize; 2 * expected_stride / size_of::<usize>()];
        hits[0] = 17;
        hits[expected_stride / size_of::<usize>()] = 43;
        let mut window = vec![0usize; records.storage / size_of::<usize>() + 2];
        let pointer = records.storage / size_of::<usize>();
        window[pointer - 1] = 2;
        window[pointer] = hits.as_ptr() as usize;
        window[pointer + 1] = 2;
        // SAFETY: the test provides two full records and a matching vector header.
        let ids: Vec<_> = unsafe { records.entries(window.as_ptr() as usize) }
            .unwrap()
            .map(|record| unsafe { record.cast::<usize>().read_unaligned() })
            .collect();
        assert_eq!(ids, [17, 43], "{fixture}");
    }
}
