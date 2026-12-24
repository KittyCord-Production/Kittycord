#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
macro_rules! page_access {
    ($page:literal, $op:literal, $slot:literal, $end:literal) => {
        concat!($page, $slot, "@PAGE\n", $op, $slot, "@PAGEOFF", $end)
    };
}

#[cfg(all(target_arch = "aarch64", not(target_os = "macos")))]
macro_rules! page_access {
    ($page:literal, $op:literal, $slot:literal, $end:literal) => {
        concat!($page, $slot, "\n", $op, ":lo12:", $slot, $end)
    };
}

#[cfg(target_arch = "aarch64")]
pub(crate) use page_access;

#[cfg(target_arch = "aarch64")]
macro_rules! load_trampoline {
    ($slot:literal) => {
        crate::utils::arm64::page_access!("adrp x16, ", "ldr x16, [x16, ", $slot, "]")
    };
}

#[cfg(target_arch = "aarch64")]
pub(crate) use load_trampoline;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addressing {
    Offset,
    PreIndex,
    PostIndex,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ins {
    Adrp {
        rd: u8,
        page: usize,
    },
    Adr {
        rd: u8,
        target: usize,
    },
    Add {
        rd: u8,
        rn: u8,
        imm: i64,
        flags: bool,
    },
    AddReg {
        rd: u8,
        rn: u8,
        rm: u8,
        sub: bool,
        flags: bool,
        extended: bool,
    },
    Load {
        rt: u8,
        rn: u8,
        offset: i64,
        size: u8,
        mode: Addressing,
        simd: bool,
    },
    Store {
        rt: u8,
        rn: u8,
        offset: i64,
        size: u8,
        mode: Addressing,
        simd: bool,
    },
    LoadIndexed {
        rt: u8,
        rn: u8,
        rm: u8,
        size: u8,
        simd: bool,
    },
    StoreIndexed {
        rt: u8,
        rn: u8,
        rm: u8,
        size: u8,
        simd: bool,
    },
    LoadPair {
        rt: u8,
        rt2: u8,
        rn: u8,
        offset: i64,
        size: u8,
        mode: Addressing,
        simd: bool,
    },
    StorePair {
        rt: u8,
        rt2: u8,
        rn: u8,
        offset: i64,
        size: u8,
        mode: Addressing,
        simd: bool,
    },
    Mov {
        rd: u8,
        imm: u64,
    },
    MovReg {
        rd: u8,
        rm: u8,
    },
    And {
        rd: u8,
        rn: u8,
        imm: u64,
    },
    // `movi vD.8b` or `vD.16b`, every byte set to `imm`.
    MoviBytes {
        rd: u8,
        imm: u8,
    },
    Movk {
        rd: u8,
        imm: u16,
        shift: u8,
    },
    Csel {
        rd: u8,
        rn: u8,
        rm: u8,
        cond: u8,
    },
    Csinc {
        rd: u8,
        rn: u8,
        rm: u8,
        cond: u8,
    },
    Csneg {
        rd: u8,
        rn: u8,
        rm: u8,
        cond: u8,
    },
    Bl(usize),
    B(usize),
    Br(u8),
    Blr(u8),
    BCond {
        cond: u8,
        target: usize,
    },
    Cbz {
        rt: u8,
        nonzero: bool,
        target: usize,
    },
    Tbz {
        rt: u8,
        bit: u8,
        nonzero: bool,
        target: usize,
    },
    Ret,
    Brk,
    Udf,
    Nop,
    Other,
}

#[allow(dead_code)]
pub const NOP: u32 = 0xD503_201F;

/// Two-word AAPCS64 register return (`x0:x1`) for `call_sret`.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair(pub usize, pub usize);

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C-unwind" fn eq_call_sret(target: usize, out: *mut u8, args: *const [usize; 8]) -> Pair {
    core::arch::naked_asm!(
        "mov x16, x0",
        "mov x8, x1",
        "mov x9, x2",
        "ldp x0, x1, [x9, #0]",
        "ldp x2, x3, [x9, #16]",
        "ldp x4, x5, [x9, #32]",
        "ldp x6, x7, [x9, #48]",
        "br x16",
    );
}

/// Call an AArch64 target with `x8 = out` (indirect struct return) and `x0..x7 = args`,
/// returning `x0:x1` directly. Safe for any return size (including >16B `sret` and <=16B values)
/// and transparent to unwinding.
///
/// # Safety
///
/// `target` must be a valid AArch64 function expecting the provided `x8`/`x0..x7` arguments.
#[cfg(target_arch = "aarch64")]
#[allow(dead_code)]
pub unsafe fn call_sret(target: usize, out: *mut u8, args: [usize; 8]) -> Pair {
    eq_call_sret(target, out, &args)
}

#[allow(dead_code)]
pub fn encode_b(from: usize, target: usize) -> Option<u32> {
    let delta = target.wrapping_sub(from) as isize;
    if delta & 3 != 0 {
        return None;
    }
    let imm26 = delta >> 2;
    if !(-(1 << 25)..(1 << 25)).contains(&imm26) {
        return None;
    }
    Some(0x1400_0000 | (imm26 as u32 & 0x03FF_FFFF))
}

#[allow(dead_code)]
pub fn encode_adrp(pc: usize, rd: u8, target_page: usize) -> Option<u32> {
    if rd >= 31 || target_page & 0xfff != 0 {
        return None;
    }
    let delta = target_page.wrapping_sub(pc & !0xfff) as isize;
    let imm21 = delta >> 12;
    if !(-(1 << 20)..(1 << 20)).contains(&imm21) {
        return None;
    }
    let imm = imm21 as u32;
    Some(0x9000_0000 | ((imm & 3) << 29) | (((imm >> 2) & 0x7FFFF) << 5) | u32::from(rd))
}

#[allow(dead_code)]
pub fn encode_add_imm(rd: u8, rn: u8, imm12: u16) -> Option<u32> {
    if rd > 31 || rn > 31 || imm12 > 0xfff {
        return None;
    }
    Some(0x9100_0000 | (u32::from(imm12) << 10) | (u32::from(rn) << 5) | u32::from(rd))
}

#[allow(dead_code)]
pub fn encode_cmp_imm(rn: u8, imm12: u16, wide: bool) -> Option<u32> {
    if rn > 31 || imm12 > 0xfff {
        return None;
    }
    let base = if wide { 0xF100_001F } else { 0x7100_001F };
    Some(base | (u32::from(imm12) << 10) | (u32::from(rn) << 5))
}

#[allow(dead_code)]
pub fn encode_movz(rd: u8, imm16: u16, wide: bool) -> Option<u32> {
    if rd > 31 {
        return None;
    }
    let base = if wide { 0xD280_0000 } else { 0x5280_0000 };
    Some(base | (u32::from(imm16) << 5) | u32::from(rd))
}

/// True if `word` can modify the stack pointer (`sp`, register 31).
#[allow(dead_code)]
pub fn writes_sp(word: u32) -> bool {
    match decode(word, 0) {
        Ins::Add {
            rd: 31, flags: false, ..
        }
        | Ins::AddReg {
            rd: 31,
            flags: false,
            extended: true,
            ..
        } => true,
        Ins::Load {
            rn: 31,
            mode: Addressing::PreIndex | Addressing::PostIndex,
            ..
        }
        | Ins::Store {
            rn: 31,
            mode: Addressing::PreIndex | Addressing::PostIndex,
            ..
        }
        | Ins::LoadPair {
            rn: 31,
            mode: Addressing::PreIndex | Addressing::PostIndex,
            ..
        }
        | Ins::StorePair {
            rn: 31,
            mode: Addressing::PreIndex | Addressing::PostIndex,
            ..
        } => true,
        // Logical immediate (AND/ORR/EOR, not ANDS) with Rd == 31 writes SP.
        _ => word & 0x1F80_0000 == 0x1200_0000 && (word >> 29) & 3 != 3 && (word & 31) == 31,
    }
}

/// Conservatively true if `word` may write GPR `reg` (for `reg < 31`, e.g. `x29`).
pub fn writes_gpr(word: u32, reg: u8) -> bool {
    if reg >= 31 {
        return false;
    }
    match decode(word, 0) {
        Ins::Adrp { rd, .. }
        | Ins::Adr { rd, .. }
        | Ins::Add { rd, .. }
        | Ins::AddReg { rd, .. }
        | Ins::Mov { rd, .. }
        | Ins::MovReg { rd, .. }
        | Ins::And { rd, .. }
        | Ins::Movk { rd, .. }
        | Ins::Csel { rd, .. }
        | Ins::Csinc { rd, .. }
        | Ins::Csneg { rd, .. } => rd == reg,
        Ins::Load { rt, rn, mode, simd, .. } => {
            (!simd && rt == reg) || (rn == reg && matches!(mode, Addressing::PreIndex | Addressing::PostIndex))
        }
        Ins::LoadIndexed { rt, simd, .. } => !simd && rt == reg,
        Ins::LoadPair {
            rt,
            rt2,
            rn,
            mode,
            simd,
            ..
        } => {
            (!simd && (rt == reg || rt2 == reg))
                || (rn == reg && matches!(mode, Addressing::PreIndex | Addressing::PostIndex))
        }
        Ins::Store { rn, mode, .. } | Ins::StorePair { rn, mode, .. } => {
            rn == reg && matches!(mode, Addressing::PreIndex | Addressing::PostIndex)
        }
        Ins::StoreIndexed { .. }
        | Ins::Bl(_)
        | Ins::B(_)
        | Ins::Br(_)
        | Ins::Blr(_)
        | Ins::BCond { .. }
        | Ins::Cbz { .. }
        | Ins::Tbz { .. }
        | Ins::Ret
        | Ins::Brk
        | Ins::Udf
        | Ins::MoviBytes { .. }
        | Ins::Nop => false,
        Ins::Other => {
            // Hints, barriers, clrex, msr/sys (except mrs), floating-point/SIMD compares/stores don't write GPRs;
            // conservatively check Rd (bits 4:0) and atomic/writeback Rn/Rs for everything else.
            if word & 0xFFFF_F000 == 0xD503_2000 || word & 0xFFFF_F000 == 0xD503_3000 {
                return false;
            }
            // SIMD/FP data processing (bit 28=0, bits 27:25=111) does not write GPR unless FCVT/FMOV/UMOV to GPR (Rd in 4:0).
            (word & 31) as u8 == reg || ((word & 0x3B00_0000 == 0x0800_0000) && (((word >> 16) & 31) as u8 == reg))
        }
    }
}

pub fn veneer(first: Ins, second: Ins, third: Ins) -> Option<usize> {
    let Ins::Adrp { rd: 16, page } = first else { return None };
    let Ins::Add {
        rd: 16,
        rn: 16,
        imm,
        flags: false,
    } = second
    else {
        return None;
    };
    (third == Ins::Br(16)).then(|| page.wrapping_add_signed(imm as isize))
}

fn signed(value: u32, bits: u32) -> i64 {
    ((value as i64) << (64 - bits)) >> (64 - bits)
}

fn ldst_width(size_bits: u32, opc: u32, simd: bool) -> Option<u8> {
    if simd {
        if opc >= 2 {
            (size_bits == 0).then_some(16)
        } else {
            Some(1 << size_bits)
        }
    } else if size_bits == 3 && opc == 2 {
        None
    } else {
        Some(1 << size_bits)
    }
}

pub fn decode(word: u32, pc: usize) -> Ins {
    let reg = |at: u32| (word >> at & 31) as u8;
    let relative = |at: u32, bits: u32| pc.wrapping_add((signed(word >> at & ((1 << bits) - 1), bits) * 4) as usize);
    let wide = word >> 31 == 1;
    match word {
        0xD503_201F => Ins::Nop,
        _ if word & 0xFFFF_0000 == 0x0000_0000 => Ins::Udf,
        _ if word & 0xFFE0_001F == 0xD420_0000 => Ins::Brk,
        _ if word & 0x1F00_0000 == 0x1000_0000 => {
            let imm = signed((word >> 3 & 0x1F_FFFC) | (word >> 29 & 3), 21);
            if wide {
                Ins::Adrp {
                    rd: reg(0),
                    page: (pc & !0xfff).wrapping_add((imm << 12) as usize),
                }
            } else {
                Ins::Adr {
                    rd: reg(0),
                    target: pc.wrapping_add(imm as usize),
                }
            }
        }
        _ if word & 0x1F80_0000 == 0x1100_0000 => {
            let imm = ((word >> 10 & 0xfff) as i64) << (12 * (word >> 22 & 1));
            Ins::Add {
                rd: reg(0),
                rn: reg(5),
                imm: if word >> 30 & 1 == 1 { -imm } else { imm },
                flags: word >> 29 & 1 == 1,
            }
        }
        _ if word & 0x1F00_0000 == 0x0B00_0000 => {
            let extended = word >> 21 & 1 == 1;
            if extended && word >> 22 & 3 != 0 {
                return Ins::Other;
            }
            Ins::AddReg {
                rd: reg(0),
                rn: reg(5),
                rm: reg(16),
                sub: word >> 30 & 1 == 1,
                flags: word >> 29 & 1 == 1,
                extended,
            }
        }
        _ if word & 0x7FE0_FFE0 == 0x2A00_03E0 => Ins::MovReg {
            rd: reg(0),
            rm: reg(16),
        },
        _ if word & 0x7FE0_0C00 == 0x1A80_0000 => Ins::Csel {
            rd: reg(0),
            rn: reg(5),
            rm: reg(16),
            cond: ((word >> 12) & 0xf) as u8,
        },
        _ if word & 0x7FE0_0C00 == 0x1A80_0400 => Ins::Csinc {
            rd: reg(0),
            rn: reg(5),
            rm: reg(16),
            cond: ((word >> 12) & 0xf) as u8,
        },
        _ if word & 0x7FE0_0C00 == 0x5A80_0400 => Ins::Csneg {
            rd: reg(0),
            rn: reg(5),
            rm: reg(16),
            cond: ((word >> 12) & 0xf) as u8,
        },
        // Unsigned-offset LDR/STR (GPR and SIMD/FP).
        _ if word & 0x3B00_0000 == 0x3900_0000 => {
            let simd = word >> 26 & 1 == 1;
            let (size_bits, opc) = (word >> 30 & 3, word >> 22 & 3);
            let Some(size) = ldst_width(size_bits, opc, simd) else {
                return Ins::Other;
            };
            let shift = size.trailing_zeros();
            let offset = (((word >> 10 & 0xfff) as usize) << shift) as i64;
            let (rt, rn) = (reg(0), reg(5));
            let is_store = if simd { opc & 1 == 0 } else { opc == 0 };
            if is_store {
                Ins::Store {
                    rt,
                    rn,
                    offset,
                    size,
                    mode: Addressing::Offset,
                    simd,
                }
            } else {
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size,
                    mode: Addressing::Offset,
                    simd,
                }
            }
        }
        // Unscaled (LDUR/STUR) and Pre/Post-indexed LDR/STR (GPR and SIMD/FP).
        _ if word & 0x3B20_0000 == 0x3800_0000 => {
            let mode = match word >> 10 & 3 {
                0 => Addressing::Offset,
                1 => Addressing::PostIndex,
                3 => Addressing::PreIndex,
                _ => return Ins::Other,
            };
            let simd = word >> 26 & 1 == 1;
            let (size_bits, opc) = (word >> 30 & 3, word >> 22 & 3);
            let Some(size) = ldst_width(size_bits, opc, simd) else {
                return Ins::Other;
            };
            let offset = signed(word >> 12 & 0x1ff, 9);
            let (rt, rn) = (reg(0), reg(5));
            let is_store = if simd { opc & 1 == 0 } else { opc == 0 };
            if is_store {
                Ins::Store {
                    rt,
                    rn,
                    offset,
                    size,
                    mode,
                    simd,
                }
            } else {
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size,
                    mode,
                    simd,
                }
            }
        }
        // Register-offset LDR/STR (GPR and SIMD/FP).
        _ if word & 0x3B20_0C00 == 0x3820_0800 => {
            let simd = word >> 26 & 1 == 1;
            let (size_bits, opc) = (word >> 30 & 3, word >> 22 & 3);
            let Some(size) = ldst_width(size_bits, opc, simd) else {
                return Ins::Other;
            };
            let (rt, rn, rm) = (reg(0), reg(5), reg(16));
            let is_store = if simd { opc & 1 == 0 } else { opc == 0 };
            if is_store {
                Ins::StoreIndexed { rt, rn, rm, size, simd }
            } else {
                Ins::LoadIndexed { rt, rn, rm, size, simd }
            }
        }
        // Load/Store Pair (GPR and SIMD/FP).
        _ if word & 0x3A00_0000 == 0x2800_0000 && word >> 30 != 3 => {
            let simd = word >> 26 & 1 == 1;
            let mode = match word >> 23 & 3 {
                0 | 2 => Addressing::Offset,
                1 => Addressing::PostIndex,
                _ => Addressing::PreIndex,
            };
            let opc = word >> 30 & 3;
            let size: i64 = if simd {
                4 << opc
            } else if opc == 2 {
                8
            } else {
                4
            };
            let (rt, rt2, rn) = (reg(0), reg(10), reg(5));
            let offset = signed(word >> 15 & 0x7f, 7) * size;
            if word >> 22 & 1 == 1 {
                Ins::LoadPair {
                    rt,
                    rt2,
                    rn,
                    offset,
                    size: size as u8,
                    mode,
                    simd,
                }
            } else {
                Ins::StorePair {
                    rt,
                    rt2,
                    rn,
                    offset,
                    size: size as u8,
                    mode,
                    simd,
                }
            }
        }
        _ if word & 0x1F80_0000 == 0x1280_0000 && word >> 29 & 3 != 1 => {
            let shift = 16 * (word >> 21 & 3);
            let imm = word >> 5 & 0xffff;
            match word >> 29 & 3 {
                3 => Ins::Movk {
                    rd: reg(0),
                    imm: imm as u16,
                    shift: shift as u8,
                },
                op => {
                    let value = (imm as u64) << shift;
                    let value = if op == 0 { !value } else { value };
                    Ins::Mov {
                        rd: reg(0),
                        imm: if wide { value } else { value & 0xffff_ffff },
                    }
                }
            }
        }
        _ if word & 0x7F80_03E0 == 0x3200_03E0 || word & 0x7F80_0000 == 0x1200_0000 => {
            let (n, immr, imms) = (word >> 22 & 1, word >> 16 & 63, word >> 10 & 63);
            let combined = n << 6 | (!imms & 63);
            if combined == 0 || (!wide && n == 1) {
                return Ins::Other;
            }
            let esize = 1u32 << (31 - combined.leading_zeros());
            let (s, r) = (imms & (esize - 1), immr & (esize - 1));
            if s == esize - 1 {
                return Ins::Other;
            }
            let mask = if esize == 64 { u64::MAX } else { (1 << esize) - 1 };
            let ones = (1u64 << (s + 1)) - 1;
            let mut imm = (ones >> r | ones << ((esize - r) % 64)) & mask;
            let mut width = esize;
            while width < 64 {
                imm |= imm << width;
                width *= 2;
            }
            let imm = if wide { imm } else { imm & 0xffff_ffff };
            if word >> 29 & 3 == 0 {
                Ins::And {
                    rd: reg(0),
                    rn: reg(5),
                    imm,
                }
            } else {
                Ins::Mov { rd: reg(0), imm }
            }
        }
        _ if word & 0x7C00_0000 == 0x1400_0000 => {
            if wide {
                Ins::Bl(relative(0, 26))
            } else {
                Ins::B(relative(0, 26))
            }
        }
        _ if word & 0xFF00_0010 == 0x5400_0000 => Ins::BCond {
            cond: (word & 15) as u8,
            target: relative(5, 19),
        },
        _ if word & 0x7E00_0000 == 0x3400_0000 => Ins::Cbz {
            rt: reg(0),
            nonzero: word >> 24 & 1 == 1,
            target: relative(5, 19),
        },
        _ if word & 0x7E00_0000 == 0x3600_0000 => Ins::Tbz {
            rt: reg(0),
            bit: (word >> 26 & 32 | word >> 19 & 31) as u8,
            nonzero: word >> 24 & 1 == 1,
            target: relative(5, 14),
        },
        _ if word & 0xFFFF_FC1F == 0xD61F_0000
            || word & 0xFFFF_F81F == 0xD61F_081F
            || word & 0xFFFF_F800 == 0xD71F_0800 =>
        {
            Ins::Br(reg(5))
        }
        _ if word & 0xFFFF_FC1F == 0xD63F_0000
            || word & 0xFFFF_F81F == 0xD63F_081F
            || word & 0xFFFF_F800 == 0xD73F_0800 =>
        {
            Ins::Blr(reg(5))
        }
        _ if word & 0xFFFF_FC1F == 0xD65F_0000 || word == 0xD65F_0BFF || word == 0xD65F_0FFF => Ins::Ret,
        _ if word & 0xBFF8_FC00 == 0x0F00_E400 => Ins::MoviBytes {
            rd: reg(0),
            imm: ((word >> 11 & 0xE0) | (word >> 5 & 31)) as u8,
        },
        _ => Ins::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Addressing, Ins, decode, encode_add_imm, encode_adrp, encode_b, encode_cmp_imm, writes_gpr, writes_sp,
    };

    #[test]
    fn windows_veneer_branches_through_the_address_in_x16() {
        let page = Ins::Adrp { rd: 16, page: 0x1000 };
        let add = Ins::Add {
            rd: 16,
            rn: 16,
            imm: 0x798,
            flags: false,
        };
        assert_eq!(super::veneer(page, add, Ins::Br(16)), Some(0x1798));
        assert_eq!(super::veneer(page, add, Ins::Br(17)), None);
        assert_eq!(super::veneer(page, add, Ins::Blr(16)), None);
        assert_eq!(
            super::veneer(Ins::Adrp { rd: 17, page: 0x1000 }, add, Ins::Br(16)),
            None
        );
    }

    #[test]
    fn decodes_operands() {
        let pc = 0x1_0000_1234;
        for (word, expected) in [
            (
                0xb0000008,
                Ins::Adrp {
                    rd: 8,
                    page: 0x1_0000_2000,
                },
            ),
            (0x10000040, Ins::Adr { rd: 0, target: pc + 8 }),
            (0x4f00e480, Ins::MoviBytes { rd: 0, imm: 4 }),
            (0x0f07e7e3, Ins::MoviBytes { rd: 3, imm: 0xff }),
            (
                0x91004108,
                Ins::Add {
                    rd: 8,
                    rn: 8,
                    imm: 0x10,
                    flags: false,
                },
            ),
            (
                0xd10043ff,
                Ins::Add {
                    rd: 31,
                    rn: 31,
                    imm: -0x10,
                    flags: false,
                },
            ),
            (
                0xf100091f,
                Ins::Add {
                    rd: 31,
                    rn: 8,
                    imm: -2,
                    flags: true,
                },
            ),
            (
                0xf9400500,
                Ins::Load {
                    rt: 0,
                    rn: 8,
                    offset: 8,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                0x39404100,
                Ins::Load {
                    rt: 0,
                    rn: 8,
                    offset: 0x10,
                    size: 1,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                0x79000500,
                Ins::Store {
                    rt: 0,
                    rn: 8,
                    offset: 2,
                    size: 2,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                0xf85d03a8,
                Ins::Load {
                    rt: 8,
                    rn: 29,
                    offset: -0x30,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (
                0xf8686be0,
                Ins::LoadIndexed {
                    rt: 0,
                    rn: 31,
                    rm: 8,
                    size: 8,
                    simd: false,
                },
            ),
            (
                0xa9bf7bfd,
                Ins::StorePair {
                    rt: 29,
                    rt2: 30,
                    rn: 31,
                    offset: -0x10,
                    size: 8,
                    mode: Addressing::PreIndex,
                    simd: false,
                },
            ),
            (
                0xa8c17bfd,
                Ins::LoadPair {
                    rt: 29,
                    rt2: 30,
                    rn: 31,
                    offset: 0x10,
                    size: 8,
                    mode: Addressing::PostIndex,
                    simd: false,
                },
            ),
            (
                0xa9057bfd,
                Ins::StorePair {
                    rt: 29,
                    rt2: 30,
                    rn: 31,
                    offset: 0x50,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
            ),
            (0xd2800540, Ins::Mov { rd: 0, imm: 0x2a }),
            (0xaa0403f6, Ins::MovReg { rd: 22, rm: 4 }),
            (
                0xcb2963ff,
                Ins::AddReg {
                    rd: 31,
                    rn: 31,
                    rm: 9,
                    sub: true,
                    flags: false,
                    extended: true,
                },
            ),
            (
                0x1a801020,
                Ins::Csel {
                    rd: 0,
                    rn: 1,
                    rm: 0,
                    cond: 1,
                },
            ),
            (
                0x12800000,
                Ins::Mov {
                    rd: 0,
                    imm: 0xffff_ffff,
                },
            ),
            (
                0xf2a00020,
                Ins::Movk {
                    rd: 0,
                    imm: 1,
                    shift: 16,
                },
            ),
            (
                0xb200c3e0,
                Ins::Mov {
                    rd: 0,
                    imm: 0x0101_0101_0101_0101,
                },
            ),
            (
                0x12001c08,
                Ins::And {
                    rd: 8,
                    rn: 0,
                    imm: 0xff,
                },
            ),
            (0x94000002, Ins::Bl(pc + 8)),
            (0x17ffffff, Ins::B(pc - 4)),
            (0xd61f0200, Ins::Br(16)),
            (0xd63f0200, Ins::Blr(16)),
            (0xd61f0c7f, Ins::Br(3)),
            (0xd71f0a11, Ins::Br(16)),
            (0xd63f091f, Ins::Blr(8)),
            (0xd73f0e11, Ins::Blr(16)),
            (
                0x54000041,
                Ins::BCond {
                    cond: 1,
                    target: pc + 8,
                },
            ),
            (
                0xb5000040,
                Ins::Cbz {
                    rt: 0,
                    nonzero: true,
                    target: pc + 8,
                },
            ),
            (
                0x36180040,
                Ins::Tbz {
                    rt: 0,
                    bit: 3,
                    nonzero: false,
                    target: pc + 8,
                },
            ),
            (0xd65f03c0, Ins::Ret),
            (0xd4200020, Ins::Brk),
            (0x00000000, Ins::Udf),
            (0xd503201f, Ins::Nop),
        ] {
            assert_eq!(decode(word, pc), expected, "{word:#010x}");
        }
    }

    #[test]
    fn encodes_and_tracks_register_writes() {
        let pc = 0x1_0000_1234;
        assert_eq!(decode(encode_b(pc, pc + 0x100).unwrap(), pc), Ins::B(pc + 0x100));
        assert_eq!(
            decode(encode_adrp(pc, 8, 0x1_0000_5000).unwrap(), pc),
            Ins::Adrp {
                rd: 8,
                page: 0x1_0000_5000
            }
        );
        assert_eq!(
            decode(encode_add_imm(8, 8, 0x123).unwrap(), pc),
            Ins::Add {
                rd: 8,
                rn: 8,
                imm: 0x123,
                flags: false
            }
        );
        assert_eq!(
            decode(encode_cmp_imm(8, 6, true).unwrap(), pc),
            Ins::Add {
                rd: 31,
                rn: 8,
                imm: -6,
                flags: true
            }
        );
        assert!(writes_sp(0xd10043ff));
        assert!(writes_sp(0xa9bf7bfd));
        assert!(!writes_sp(0xa9057bfd));
        assert!(!writes_sp(0xf100091f));
        assert!(writes_gpr(0x910143fd, 29));
        assert!(writes_gpr(0xa8c17bfd, 29));
        assert!(!writes_gpr(0xa9057bfd, 29));
        assert!(!writes_gpr(0xd503201f, 29));
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn call_sret_passes_x8_and_eight_arguments() {
        #[repr(C)]
        #[derive(Debug, PartialEq, Eq)]
        struct Big([usize; 4]);

        extern "C-unwind" fn big(
            a0: usize,
            a1: usize,
            a2: usize,
            a3: usize,
            a4: usize,
            a5: usize,
            a6: usize,
            a7: usize,
        ) -> Big {
            Big([a0 + a1, a2 + a3, a4 + a5, a6 + a7])
        }

        extern "C-unwind" fn pair(a0: usize, a1: usize) -> super::Pair {
            super::Pair(a0 ^ 0xaa, a1 ^ 0x55)
        }

        let mut out = core::mem::MaybeUninit::<Big>::uninit();
        // SAFETY: `big` takes 8 usize args and returns a 32-byte struct via x8.
        unsafe {
            super::call_sret(
                big as *const () as usize,
                out.as_mut_ptr().cast(),
                [1, 2, 3, 4, 5, 6, 7, 8],
            );
            assert_eq!(out.assume_init(), Big([3, 7, 11, 15]));

            let got = super::call_sret(
                pair as *const () as usize,
                core::ptr::null_mut(),
                [0x10, 0x20, 0, 0, 0, 0, 0, 0],
            );
            assert_eq!(got, super::Pair(0xba, 0x75));
        }
    }
}
