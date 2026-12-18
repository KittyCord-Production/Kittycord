use std::collections::BTreeSet;
use std::mem::MaybeUninit;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::{Image, Ins, Replay, locate, sprite::SpritePaint, x64_function};
use crate::utils::arm64::Addressing;

pub(super) struct Retention {
    grow: usize,
    bounds: usize,
    #[cfg_attr(target_arch = "x86_64", allow(dead_code))]
    indirect: bool,
}

impl Retention {
    pub(super) fn locate(image: &Image, replay: &Replay, sprites: &SpritePaint) -> Option<Self> {
        let (grow, indirect) = if image.arm64 {
            let indirect = arm_cull(image, sprites)?;
            (arm_grow(image, sprites.insertion, replay)?, indirect)
        } else {
            if !x64_cull(image, sprites) {
                return None;
            }
            (x64_grow(image, sprites.insertion, replay)?, false)
        };
        Some(Self {
            grow,
            bounds: sprites.geometry,
            indirect,
        })
    }

    pub(super) unsafe fn retain(
        &self,
        header: *mut usize,
        cursor: usize,
        stride: usize,
        logical: *const u8,
        projected: *const u8,
    ) -> bool {
        // SAFETY: the verified Scene borrows the projected primitive for this
        // test. The helper reads it and writes an initialized Bounds value.
        if !unsafe { self.culled(projected) } {
            return false;
        }
        // SAFETY: insertion and replay agree on the Vec layout and the native reserve call.
        unsafe { append(header, cursor, stride, logical, self.grow) }
    }

    unsafe fn culled(&self, operation: *const u8) -> bool {
        let mut bounds = MaybeUninit::<[f32; 4]>::uninit();
        // SAFETY: the culling locator checked the caller's output slot and
        // primitive reference, including the native indirect result ABI.
        #[cfg(target_arch = "aarch64")]
        unsafe {
            if self.indirect {
                crate::utils::arm64::call_sret(
                    self.bounds,
                    bounds.as_mut_ptr().cast(),
                    [operation as usize, 0, 0, 0, 0, 0, 0, 0],
                );
            } else {
                let native: unsafe extern "C-unwind" fn(*mut [f32; 4], *const u8) = std::mem::transmute(self.bounds);
                native(bounds.as_mut_ptr(), operation);
            }
        }
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let native: unsafe extern "C-unwind" fn(*mut [f32; 4], *const u8) = std::mem::transmute(self.bounds);
            native(bounds.as_mut_ptr(), operation);
        }
        let [_, _, width, height] = unsafe { bounds.assume_init() };
        width.is_finite() && height.is_finite() && (width <= 0.0 || height <= 0.0)
    }
}

unsafe fn append(header: *mut usize, cursor: usize, stride: usize, source: *const u8, grow: usize) -> bool {
    // SAFETY: the caller supplies the live Vec and a separate native
    // operation. Only a successful append takes ownership of the operation.
    unsafe {
        let capacity = header.read_unaligned();
        let length = header.add(2).read_unaligned();
        let max = isize::MAX as usize / stride;
        if length != cursor || length > capacity || capacity > max {
            return false;
        }
        if length == capacity {
            let reserve: unsafe extern "C-unwind" fn(*mut usize) = std::mem::transmute(grow);
            reserve(header);
        }
        let capacity = header.read_unaligned();
        let data = header.add(1).cast::<*mut u8>().read_unaligned();
        if data.is_null() || length >= capacity || capacity > max || header.add(2).read_unaligned() != length {
            return false;
        }
        data.add(length * stride).copy_from_nonoverlapping(source, stride);
        header.add(2).write_unaligned(length + 1);
    }
    true
}

fn same_target(targets: impl Iterator<Item = usize>) -> Option<usize> {
    let mut entries = targets.collect::<BTreeSet<_>>();
    let grow = entries.pop_first()?;
    entries.is_empty().then_some(grow)
}

fn read_x64(op: &Instruction, base: Register, offset: usize, size: usize) -> bool {
    op.op1_kind() == OpKind::Memory
        && op.memory_base() == base
        && op.memory_index() == Register::None
        && op.memory_displacement64() == offset as u64
        && op.memory_size().size() == size
}

fn x64_cull(image: &Image, sprites: &SpritePaint) -> bool {
    let Some(code) = x64_function(image, sprites.insertion) else {
        return false;
    };
    let [out, src, ..] = locate::abi(image).0;
    let code: Vec<_> = code.into_iter().filter(|op| op.mnemonic() != Mnemonic::Nop).collect();
    code.iter().enumerate().take(55).any(|(at, call)| {
        let Some([w, wc, ws, wh, wx, wb, h, hc, hs, hh, hx, hb, layers]) = code.get(at + 1..at + 14) else {
            return false;
        };
        let setup = &code[at.saturating_sub(3)..at];
        let Some(slot) = setup.iter().rev().find(|ins| ins.op0_register() == out) else {
            return false;
        };
        let base = slot.memory_base();
        let offset = slot.memory_displacement64() as usize;
        let test = |load: &Instruction,
                    copy: &Instruction,
                    sign: &Instruction,
                    shift: &Instruction,
                    xor: &Instruction,
                    branch: &Instruction,
                    dimension| {
            let value = load.op0_register();
            let order = copy.op0_register();
            load.mnemonic() == Mnemonic::Mov
                && read_x64(load, base, offset + dimension, 4)
                && copy.mnemonic() == Mnemonic::Mov
                && copy.op1_register() == value
                && sign.mnemonic() == Mnemonic::Sar
                && sign.op0_register() == order
                && sign.immediate8() == 31
                && shift.mnemonic() == Mnemonic::Shr
                && shift.op0_register() == order
                && shift.immediate8() == 1
                && xor.mnemonic() == Mnemonic::Xor
                && xor.op0_register() == order
                && xor.op1_register() == value
                && branch.mnemonic() == Mnemonic::Jle
        };
        slot.mnemonic() == Mnemonic::Lea
            && slot.op0_register() == out
            && matches!(base, Register::RBP | Register::RSP)
            && setup.iter().all(|ins| {
                ins.op0_register() != src || ins.mnemonic() == Mnemonic::Mov && ins.op1_register().is_gpr64()
            })
            && locate::call_target(image, call) == Some(sprites.geometry)
            && test(w, wc, ws, wh, wx, wb, 8)
            && test(h, hc, hs, hh, hx, hb, 12)
            && wb.near_branch_target() == hb.near_branch_target()
            && layers.mnemonic() == Mnemonic::Cmp
            && layers.op0_kind() == OpKind::Memory
            && layers.memory_displacement64() as usize == sprites.layers
    })
}

fn x64_grow(image: &Image, insertion: usize, replay: &Replay) -> Option<usize> {
    let code = x64_function(image, insertion)?;
    let arg = locate::abi(image).0[0];
    same_target(code.windows(5).filter_map(|ops| {
        let [length, cap, enough, slot, call] = ops else {
            return None;
        };
        let scene = length.memory_base();
        let offset = replay.operations;
        if length.mnemonic() != Mnemonic::Mov
            || !read_x64(length, scene, offset + 16, 8)
            || cap.mnemonic() != Mnemonic::Cmp
            || cap.op0_register() != length.op0_register()
            || !read_x64(cap, scene, offset, 8)
            || enough.mnemonic() != Mnemonic::Jne
            || slot.mnemonic() != Mnemonic::Lea
            || slot.op0_register() != arg
            || slot.memory_base() != scene
            || slot.memory_index() != Register::None
            || slot.memory_displacement64() != offset as u64
        {
            return None;
        }
        let grow = locate::call_target(image, call)?;
        x64_grow_layout(image, grow, replay.operation_size).then_some(grow)
    }))
}

fn x64_grow_layout(image: &Image, entry: usize, stride: usize) -> bool {
    let Some(code) = x64_function(image, entry) else {
        return false;
    };
    let win64 = locate::abi(image).0[0] == Register::RCX;
    code.windows(5).take(5).any(|ops| {
        let [cap, a, b, c, call] = ops else { return false };
        let imm = |op: &Instruction, reg, value| {
            op.mnemonic() == Mnemonic::Mov
                && op.op0_register() == reg
                && op.op1_kind() == OpKind::Immediate32
                && op.immediate32() == value
        };
        let layout = if win64 {
            read_x64(cap, Register::RCX, 0, 8)
                && cap.op0_register() == Register::RDX
                && a.mnemonic() == Mnemonic::Mov
                && a.op0_kind() == OpKind::Memory
                && a.memory_base() == Register::RSP
                && a.memory_displacement64() == 32
                && a.op1_kind() == OpKind::Immediate32to64
                && a.immediate32to64() == stride as i64
                && imm(b, Register::R8D, 1)
                && imm(c, Register::R9D, 8)
        } else {
            read_x64(cap, Register::RDI, 0, 8)
                && cap.op0_register() == Register::RSI
                && imm(a, Register::EDX, 1)
                && imm(b, Register::ECX, 8)
                && imm(c, Register::R8D, stride as u32)
        };
        layout && cap.mnemonic() == Mnemonic::Mov && locate::call_target(image, call).is_some()
    })
}

fn arm_body(image: &Image, entry: usize) -> Option<Vec<(usize, Ins)>> {
    let (start, end) = image.function_bounds(entry)?;
    (start == entry).then_some(())?;
    locate::decode_arm64(image, start, end.checked_sub(start)?).ok()
}

// The bounds helper writes through x8 or, when it returns nothing, through x0 with the primitive in x1.
fn arm_cull(image: &Image, sprites: &SpritePaint) -> Option<bool> {
    let code = arm_body(image, sprites.insertion)?;
    code.iter().enumerate().take(42).find_map(|(at, &(_, call))| {
        if call != Ins::Bl(sprites.geometry) {
            return None;
        }
        let setup = &code[at.saturating_sub(3)..at];
        let (out, frame, result) = setup.iter().rev().find_map(|&(_, ins)| match ins {
            Ins::Add {
                rd: rd @ (0 | 8),
                rn: rn @ (29 | 31),
                imm,
                flags: false,
            } => Some((rd, rn, imm)),
            _ => None,
        })?;
        let primitive = if out == 8 { 0 } else { 1 };
        if out == 8 && !setup.iter().any(|&(_, ins)| ins == Ins::MovReg { rd: 0, rm: 1 }) {
            return None;
        }
        let [
            (_, first),
            _,
            _,
            (_, compare_width),
            (
                _,
                Ins::BCond {
                    cond: 11,
                    target: empty_width,
                },
            ),
            (_, second),
            _,
            _,
            (_, compare_height),
            (
                _,
                Ins::BCond {
                    cond: 13,
                    target: empty_height,
                },
            ),
            (_, Ins::Load { offset: layers, .. }),
        ] = *code.get(at + 1..at + 12)?
        else {
            return None;
        };
        let test = |load, cmp, dimension, expected| {
            let Ins::Load {
                rt,
                rn,
                offset,
                size: 4,
                mode: Addressing::Offset,
                simd: false,
            } = load
            else {
                return false;
            };
            rn == frame
                && offset == result + dimension
                && matches!(cmp, Ins::Add { rd: 31, rn, imm, flags: true } if rn == rt && imm == expected)
        };
        if usize::try_from(layers).ok() != Some(sprites.layers)
            || empty_width != empty_height
            || !test(first, compare_width, 8, -1)
            || !test(second, compare_height, 12, 0)
            || setup
                .iter()
                .any(|&(_, ins)| matches!(ins, Ins::MovReg { rd, .. } if rd == primitive && out == 0))
        {
            return None;
        }
        // An empty primitive is dropped where the check fails.
        let empty = code.binary_search_by_key(&empty_width, |(pc, _)| *pc).ok()?;
        matches!(
            code.get(empty..empty + 2)?,
            [
                (
                    _,
                    Ins::Add {
                        rd: 0,
                        flags: false,
                        ..
                    } | Ins::MovReg { rd: 0, .. }
                ),
                (_, Ins::Bl(_)),
            ]
        )
        .then_some(out == 8)
    })
}

fn arm_grow(image: &Image, insertion: usize, replay: &Replay) -> Option<usize> {
    let code = arm_body(image, insertion)?;
    same_target(code.windows(6).filter_map(|ops| {
        let [
            (
                _,
                Ins::Load {
                    rt: length,
                    rn: scene,
                    offset: len,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
            (
                _,
                Ins::Load {
                    rt: capacity,
                    rn: owner,
                    offset: cap,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
            (
                _,
                Ins::AddReg {
                    rd: 31,
                    rn,
                    rm,
                    sub: true,
                    flags: true,
                    ..
                },
            ),
            (_, Ins::BCond { cond: 1, .. }),
            (
                _,
                Ins::Add {
                    rd: 0,
                    rn: base,
                    imm,
                    flags: false,
                },
            ),
            (_, Ins::Bl(entry)),
        ] = *ops
        else {
            return None;
        };
        if scene != owner
            || scene != base
            || rn != length
            || rm != capacity
            || cap != replay.operations as i64
            || len != cap + 16
            || imm != cap
        {
            return None;
        }
        let grow = arm_body(image, entry)?;
        grow.windows(5)
            .take(4)
            .any(|ops| {
                matches!(
                    ops,
                    [
                        (_, Ins::Load { rt: 1, rn: 0, offset: 0, size: 8, simd: false, .. }),
                        (_, Ins::Mov { rd: 2, imm: 1 }),
                        (_, Ins::Mov { rd: 3, imm: 8 }),
                        (_, Ins::Mov { rd: 4, imm }),
                        (_, Ins::Bl(_)),
                    ] if *imm == replay.operation_size as u64
                )
            })
            .then_some(entry)
    }))
}

#[test]
fn surface_transform_retains_a_culled_operation_in_native_cache_order() {
    unsafe extern "C-unwind" fn reserve(header: *mut usize) {
        // SAFETY: the test owns two slots and presents a capacity of one.
        unsafe { header.write(2) };
    }

    let stride = 256;
    let mut slots = [[0u8; 256]; 2];
    let mut header = [1usize, slots.as_mut_ptr() as usize, 1];
    slots[0].fill(0x21);
    let hidden = [0x43u8; 256];
    let grow = reserve as *const () as usize;
    // SAFETY: native layout is represented by the test header and slots.
    assert!(!unsafe { append(header.as_mut_ptr(), 0, stride, hidden.as_ptr(), grow) });

    #[cfg(target_arch = "x86_64")]
    {
        unsafe extern "C-unwind" fn bounds(out: *mut [f32; 4], primitive: *const u8) {
            // SAFETY: this test passes its synthetic primitive bounds by reference.
            unsafe { out.write(primitive.cast::<[f32; 4]>().read()) };
        }

        let retention = Retention {
            grow,
            bounds: bounds as *const () as usize,
            indirect: false,
        };
        let visible = [10.0f32, 10.0, 40.0, 20.0];
        let clipped = [10.0f32, 10.0, 0.0, 20.0];
        // SAFETY: the test owns the cache and both projected primitives for the call.
        assert!(!unsafe { retention.retain(header.as_mut_ptr(), 1, stride, hidden.as_ptr(), visible.as_ptr().cast()) });
        assert_eq!(header[2], 1);
        assert!(unsafe { retention.retain(header.as_mut_ptr(), 1, stride, hidden.as_ptr(), clipped.as_ptr().cast()) });
    }

    #[cfg(not(target_arch = "x86_64"))]
    assert!(unsafe { append(header.as_mut_ptr(), 1, stride, hidden.as_ptr(), grow) });
    assert_eq!(header[0], 2);
    assert_eq!(header[2], 2);
    assert_eq!(slots, [[0x21; 256], hidden]);
}
