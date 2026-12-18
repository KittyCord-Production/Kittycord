use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(target_arch = "x86_64")]
use iced_x86::{BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, InstructionBlock, Mnemonic, OpKind};

use crate::utils::sys;

#[cfg(target_arch = "x86_64")]
const JMP_LEN: usize = 14;
const TRAMPOLINE_CAP: usize = 128;
#[cfg(target_arch = "x86_64")]
const SCAN_LEN: usize = 1024;

// jmp qword [rip+0]; <abs addr>
#[cfg(target_arch = "x86_64")]
fn abs_jmp(target: usize) -> [u8; JMP_LEN] {
    let mut j = [0u8; JMP_LEN];
    j[0] = 0xFF;
    j[1] = 0x25;
    j[6..].copy_from_slice(&(target as u64).to_le_bytes());
    j
}

#[cfg(any(test, target_arch = "aarch64"))]
mod aarch64 {
    // ldr x16, #8; br x16; <abs addr>
    pub fn abs_jmp(target: u64) -> [u32; 4] {
        [0x5800_0050, 0xD61F_0200, target as u32, (target >> 32) as u32]
    }

    fn sext(value: u32, bits: u32) -> i64 {
        (i64::from(value) << (64 - bits)) >> (64 - bits)
    }

    pub fn branch_target(word: u32, pc: u64) -> Option<u64> {
        let offset = if word & 0x7C00_0000 == 0x1400_0000 {
            sext(word & 0x03FF_FFFF, 26)
        } else if word & 0xFF00_0000 == 0x5400_0000 || word & 0x7E00_0000 == 0x3400_0000 {
            sext((word >> 5) & 0x7FFFF, 19)
        } else if word & 0x7E00_0000 == 0x3600_0000 {
            sext((word >> 5) & 0x3FFF, 14)
        } else {
            return None;
        };
        Some(pc.wrapping_add((offset * 4) as u64))
    }

    pub fn branch_into(body: &[u32], at: u64, lo: u64, hi: u64) -> Option<u64> {
        body.iter().enumerate().find_map(|(i, &word)| {
            let pc = at + 4 * i as u64;
            branch_target(word, pc).filter(|&t| lo < t && t < hi).map(|_| pc)
        })
    }

    // Position independent output; clobbers x16 on branches, x17 on FP literals.
    pub fn relocate(words: &[u32], from: u64) -> Result<Vec<u32>, String> {
        let end = from + 4 * words.len() as u64;
        let mut out = Vec::new();
        for (i, &word) in words.iter().enumerate() {
            let pc = from + 4 * i as u64;
            if i + 1 < words.len()
                && (word & 0xFC00_0000 == 0x1400_0000
                    || word & 0xFEFF_F000 == 0xD61F_0000
                    || word & 0xFFFF_F000 == 0xD65F_0000)
            {
                return Err(format!("function ends inside the patched range at {pc:#x}"));
            }
            if let Some(target) = branch_target(word, pc) {
                if (from..end).contains(&target) {
                    return Err(format!("branch at {pc:#x} targets the patched range"));
                }
                if word & 0x7C00_0000 == 0x1400_0000 {
                    if word >> 31 == 0 {
                        out.extend(abs_jmp(target));
                    } else {
                        out.extend([
                            0x5800_0050,
                            0x1400_0003,
                            target as u32,
                            (target >> 32) as u32,
                            0xD63F_0200,
                        ]);
                    }
                    continue;
                }
                out.push(if word & 0xFF00_0000 == 0x5400_0000 {
                    if word & 0xE == 0xE {
                        return Err(format!("unrelocatable b.al/b.nv at {pc:#x}"));
                    }
                    (word & 0xFF00_0010) | 5 << 5 | (word & 0xF) ^ 1
                } else if word & 0x7E00_0000 == 0x3400_0000 {
                    (word & 0xFF00_001F ^ 0x0100_0000) | 5 << 5
                } else {
                    (word & 0xFFF8_001F ^ 0x0100_0000) | 5 << 5
                });
                out.extend(abs_jmp(target));
            } else if word & 0x1F00_0000 == 0x1000_0000 {
                let imm = sext(((word >> 5) & 0x7FFFF) << 2 | (word >> 29) & 3, 21);
                let value = if word >> 31 == 0 {
                    pc.wrapping_add(imm as u64)
                } else {
                    (pc & !0xFFF).wrapping_add((imm << 12) as u64)
                };
                out.extend([
                    0x5800_0040 | (word & 0x1F),
                    0x1400_0003,
                    value as u32,
                    (value >> 32) as u32,
                ]);
            } else if word & 0x3B00_0000 == 0x1800_0000 {
                let addr = pc.wrapping_add((sext((word >> 5) & 0x7FFFF, 19) * 4) as u64);
                if (from..end).contains(&addr) {
                    return Err(format!("literal at {pc:#x} lies in the patched range"));
                }
                let (rt, simd) = (word & 0x1F, word >> 26 & 1 == 1);
                let load = match (word >> 30, simd) {
                    (0, false) => 0xB940_0000,
                    (1, false) => 0xF940_0000,
                    (2, false) => 0xB980_0000,
                    (3, false) => continue,
                    (0, true) => 0xBD40_0000,
                    (1, true) => 0xFD40_0000,
                    (2, true) => 0x3DC0_0000,
                    _ => return Err(format!("unrelocatable literal load at {pc:#x}")),
                };
                let base = if simd || rt == 31 { 17 } else { rt };
                out.extend([
                    0x5800_0040 | base,
                    0x1400_0003,
                    addr as u32,
                    (addr >> 32) as u32,
                    load | base << 5 | rt,
                ]);
            } else {
                out.push(word);
            }
        }
        Ok(out)
    }
}

pub struct Hook {
    target: usize,
    stolen: Vec<u8>,
    trampoline: usize,
}

impl Hook {
    /// # Safety
    ///
    /// `target` must begin a function with enough relocatable instructions
    /// for the entry jump, and `detour` must share its ABI. `slot` is where the
    /// detour reads the trampoline, and it is set before the entry is patched.
    /// No other thread may be running `target`, and the kibibyte after it must be readable.
    #[cfg(target_arch = "x86_64")]
    pub unsafe fn install(target: usize, detour: usize, slot: &AtomicUsize) -> Result<Hook, String> {
        let trampoline = sys::alloc_exec_near(target, TRAMPOLINE_CAP);
        if trampoline == 0 {
            return Err("trampoline allocation failed".to_owned());
        }
        let stub = trampoline + TRAMPOLINE_CAP - JMP_LEN;
        let rel = i32::try_from((stub as i64).wrapping_sub(target as i64 + 5)).ok();
        let patch_len = if rel.is_some() { 5 } else { JMP_LEN };

        let head = std::slice::from_raw_parts(target as *const u8, 32);
        let mut decoder = Decoder::with_ip(64, head, target as u64, DecoderOptions::NONE);
        let mut instrs = Vec::new();
        let mut taken = 0usize;
        while taken < patch_len {
            let insn = decoder.decode();
            if insn.is_invalid() {
                return Err(format!("undecodable instruction at {:#x}", target + taken));
            }
            taken += insn.len();
            instrs.push(insn);
            if taken < patch_len
                && matches!(
                    insn.mnemonic(),
                    Mnemonic::Ret | Mnemonic::Jmp | Mnemonic::Int3 | Mnemonic::Ud2
                )
            {
                return Err(format!(
                    "function at {target:#x} is shorter than the {patch_len} byte entry jump"
                ));
            }
        }

        let body = std::slice::from_raw_parts((target + taken) as *const u8, SCAN_LEN);
        let into_patch = Decoder::with_ip(64, body, (target + taken) as u64, DecoderOptions::NONE)
            .into_iter()
            .take_while(|insn| !insn.is_invalid() && insn.mnemonic() != Mnemonic::Int3)
            .find(|insn| {
                insn.op0_kind() == OpKind::NearBranch64
                    && (target + 1..target + taken).contains(&(insn.near_branch_target() as usize))
            });
        if let Some(branch) = into_patch {
            return Err(format!("branch at {:#x} targets the patched entry", branch.ip()));
        }

        let block = InstructionBlock::new(&instrs, trampoline as u64);
        let mut moved = BlockEncoder::encode(64, block, BlockEncoderOptions::NONE)
            .map_err(|e| format!("relocating stolen bytes: {e}"))?
            .code_buffer;
        moved.extend_from_slice(&abs_jmp(target + taken));
        if moved.len() > TRAMPOLINE_CAP - JMP_LEN {
            return Err("trampoline larger than reserved".to_owned());
        }
        if !sys::write_code(trampoline, &moved) || !sys::write_code(stub, &abs_jmp(detour)) {
            return Err("could not write trampoline".to_owned());
        }

        let stolen = head[..taken].to_vec();
        let mut patch = match rel {
            Some(rel) => [&[0xE9][..], &rel.to_le_bytes()].concat(),
            None => abs_jmp(detour).to_vec(),
        };
        patch.resize(taken, 0x90);
        let before = slot.swap(trampoline, Ordering::Release);
        if !sys::write_code(target, &patch) {
            slot.store(before, Ordering::Release);
            return Err(format!("could not patch entry at {target:#x}"));
        }

        Ok(Hook {
            target,
            stolen,
            trampoline,
        })
    }

    /// # Safety
    ///
    /// `target` must begin a function with 16 bytes of relocatable
    /// instructions, and `detour` must share its ABI. `slot` is where the
    /// detour reads the trampoline, and it is set before the entry is patched.
    #[cfg(target_arch = "aarch64")]
    pub unsafe fn install(target: usize, detour: usize, slot: &AtomicUsize) -> Result<Hook, String> {
        const PATCH_WORDS: usize = 4;
        const SCAN_WORDS: usize = 256;
        if target & 3 != 0 {
            return Err(format!("unaligned target {target:#x}"));
        }
        // Stay within the current 16 KiB Apple Silicon page when scanning beyond the entry so
        // functions near a segment end or small allocations cannot fault.
        let page_end = (target & !0x3fff) + 0x4000;
        let max_words = ((page_end - target) / 4).clamp(PATCH_WORDS, PATCH_WORDS + SCAN_WORDS);
        let head = std::slice::from_raw_parts(target as *const u32, max_words);
        let end = target + PATCH_WORDS * 4;
        if let Some(site) = aarch64::branch_into(&head[PATCH_WORDS..], end as u64, target as u64, end as u64) {
            return Err(format!("branch at {site:#x} targets the patched entry"));
        }
        let mut moved = aarch64::relocate(&head[..PATCH_WORDS], target as u64)?;
        moved.extend(aarch64::abs_jmp(end as u64));
        let moved: Vec<u8> = moved.iter().flat_map(|w| w.to_le_bytes()).collect();
        if moved.len() > TRAMPOLINE_CAP {
            return Err("trampoline larger than reserved".to_owned());
        }

        let trampoline = sys::alloc_exec_near(target, TRAMPOLINE_CAP);
        if trampoline == 0 {
            return Err("trampoline allocation failed".to_owned());
        }
        if !sys::write_code(trampoline, &moved) {
            return Err("could not write trampoline".to_owned());
        }

        let stolen = std::slice::from_raw_parts(target as *const u8, end - target).to_vec();
        let patch: Vec<u8> = aarch64::abs_jmp(detour as u64)
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let before = slot.swap(trampoline, Ordering::Release);
        if !sys::write_code(target, &patch) {
            slot.store(before, Ordering::Release);
            return Err(format!("could not patch entry at {target:#x}"));
        }

        Ok(Hook {
            target,
            stolen,
            trampoline,
        })
    }

    /// # Safety
    ///
    /// Every target and detour must meet `install`, and no other thread may run a target
    /// before this returns. An error names the position of the hook that failed.
    pub unsafe fn install_all(hooks: &[(usize, usize, &AtomicUsize)]) -> Result<(), (usize, String)> {
        let mut installed: Vec<Hook> = Vec::new();
        for (position, &(target, detour, slot)) in hooks.iter().enumerate() {
            match Hook::install(target, detour, slot) {
                Ok(hook) => installed.push(hook),
                Err(err) => {
                    let kept = installed.iter().rev().filter(|hook| !hook.remove()).count();
                    let earlier = if kept == 0 {
                        "the earlier ones were removed".to_owned()
                    } else {
                        format!("{kept} of the earlier ones could not be removed")
                    };
                    return Err((position, format!("hook at {target:#x} failed, {earlier}: {err}")));
                }
            }
        }
        Ok(())
    }

    pub fn trampoline(&self) -> usize {
        self.trampoline
    }

    /// # Safety
    ///
    /// No thread may be executing inside the overwritten prologue.
    #[must_use]
    pub unsafe fn remove(&self) -> bool {
        sys::write_code(self.target, &self.stolen)
    }
}

extern "system" fn selftest_detour() -> u32 {
    0x5678
}

pub fn self_test() -> String {
    // mov eax,0x1234; nop*9; ret; pad
    #[cfg(target_arch = "x86_64")]
    const STUB: [u8; 16] = [
        0xB8, 0x34, 0x12, 0x00, 0x00, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0xC3, 0x90,
    ];
    // ldr w2, #20; adr x1, #16; ldr w0, [x1]; add w0, w0, w2; ret; .word 0x91a
    #[cfg(target_arch = "aarch64")]
    const STUB: [u8; 24] = [
        0xA2, 0x00, 0x00, 0x18, 0x81, 0x00, 0x00, 0x10, 0x20, 0x00, 0x40, 0xB9, 0x00, 0x00, 0x02, 0x0B, 0xC0, 0x03,
        0x5F, 0xD6, 0x1A, 0x09, 0x00, 0x00,
    ];
    // SAFETY: a stub we author, in memory we allocate executable.
    unsafe {
        let stub = sys::alloc_exec(64);
        if stub == 0 {
            return "hook: self-test could not allocate stub".to_owned();
        }
        if !sys::write_code(stub, &STUB) {
            return "hook: self-test could not write stub".to_owned();
        }

        let slot = AtomicUsize::new(0);
        let hook = match Hook::install(stub, selftest_detour as *const () as usize, &slot) {
            Ok(hook) => hook,
            Err(err) => return format!("hook: self-test install failed: {err}"),
        };
        let hooked: extern "system" fn() -> u32 = std::mem::transmute(stub);
        let original: extern "system" fn() -> u32 = std::mem::transmute(hook.trampoline());
        // A fresh thread, so a MAP_JIT trampoline runs in the default per-thread JIT state.
        let (detoured, passthrough) = std::thread::spawn(move || (hooked(), original()))
            .join()
            .unwrap_or_default();
        if !hook.remove() {
            return "hook: self-test could not restore its stub".to_owned();
        }
        if detoured == 0x5678 && passthrough == 0x1234 {
            "hook: self-test ok".to_owned()
        } else {
            format!("hook: self-test wrong (detour {detoured:#x}, trampoline {passthrough:#x})")
        }
    }
}

/// Replace a validated direct call, or an x86-64 call through a pointer, with a relay to the supplied function.
pub fn replace_direct_call(
    image: &crate::utils::image::Image,
    site: usize,
    original: usize,
    detour: usize,
    initialize: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), String> {
    #[cfg(target_arch = "x86_64")]
    let (relay, jump, patch) = {
        use iced_x86::{Code, Decoder, DecoderOptions, Register};
        let bytes = image.read(site, 6).ok_or("call site is outside the image")?;
        let call = Decoder::with_ip(64, bytes, site as u64, DecoderOptions::NONE).decode();
        let direct = call.code() == Code::Call_rel32_64 && call.near_branch_target() as usize == original;
        let through_pointer = call.code() == Code::Call_rm64
            && call.memory_base() == Register::RIP
            && image.read_uint(call.memory_displacement64() as usize, 8) == Some(original);
        if !direct && !through_pointer {
            return Err("direct call changed".into());
        }
        let relay = crate::utils::sys::alloc_exec_near(site, 14);
        if relay == 0 {
            return Err("call relay allocation failed".into());
        }
        let offset = i32::try_from(relay as isize - (site + 5) as isize).map_err(|_| "call relay out of range")?;
        let mut jump = vec![0; 14];
        jump[..2].copy_from_slice(&[0xff, 0x25]);
        jump[6..].copy_from_slice(&detour.to_le_bytes());
        let mut patch = vec![0xe8, 0, 0, 0, 0, 0x90];
        patch[1..5].copy_from_slice(&offset.to_le_bytes());
        patch.truncate(call.len());
        (relay, jump, patch)
    };
    #[cfg(target_arch = "aarch64")]
    let (relay, jump, patch) = {
        let word = image.read_uint(site, 4).ok_or("call site is outside the image")?;
        if crate::utils::arm64::decode(word as u32, site) != crate::utils::arm64::Ins::Bl(original) {
            return Err("direct call changed".into());
        }
        let relay = crate::utils::sys::alloc_exec_near(site, 16);
        if relay == 0 {
            return Err("call relay allocation failed".into());
        }
        let call = crate::utils::arm64::encode_b(site, relay).ok_or("call relay out of range")? | 0x8000_0000;
        let jump: Vec<u8> = aarch64::abs_jmp(detour as u64)
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        (relay, jump, call.to_le_bytes().to_vec())
    };
    initialize()?;
    // SAFETY: relay is newly allocated. The caller installs during startup and the original
    // five-byte instruction and destination have been checked above.
    if !unsafe { crate::utils::sys::write_code(relay, &jump) && crate::utils::sys::write_code(site, &patch) } {
        return Err("could not write direct call relay".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::aarch64::{abs_jmp, branch_into, relocate};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn a_failed_hook_takes_the_earlier_ones_of_its_group_with_it_arm64() {
        extern "C" fn detour() -> u32 {
            7
        }
        // mov w0, #0x1234; nop; nop; nop; ret
        const HOOKABLE: [u8; 20] = [
            0x80, 0x46, 0x82, 0x52, 0x1F, 0x20, 0x03, 0xD5, 0x1F, 0x20, 0x03, 0xD5, 0x1F, 0x20, 0x03, 0xD5, 0xC0, 0x03,
            0x5F, 0xD6,
        ];
        // ret; nop; nop; nop (too short: ends inside patched range)
        const TOO_SHORT: [u8; 16] = [
            0xC0, 0x03, 0x5F, 0xD6, 0x1F, 0x20, 0x03, 0xD5, 0x1F, 0x20, 0x03, 0xD5, 0x1F, 0x20, 0x03, 0xD5,
        ];
        static SLOTS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
        // SAFETY: the code is ours, in memory allocated executable, and nothing else runs it.
        unsafe {
            let (first, second) = (crate::utils::sys::alloc_exec(64), crate::utils::sys::alloc_exec(64));
            assert!(crate::utils::sys::write_code(first, &HOOKABLE));
            assert!(crate::utils::sys::write_code(second, &TOO_SHORT));
            let detour = detour as *const () as usize;
            let (position, err) =
                super::Hook::install_all(&[(first, detour, &SLOTS[0]), (second, detour, &SLOTS[1])]).unwrap_err();
            assert_eq!(position, 1);
            assert!(err.starts_with(&format!("hook at {second:#x} failed")), "{err}");
            assert_eq!(
                std::slice::from_raw_parts(first as *const u8, HOOKABLE.len()),
                &HOOKABLE
            );
            assert_eq!(
                std::slice::from_raw_parts(second as *const u8, TOO_SHORT.len()),
                &TOO_SHORT
            );
            let _ = Ordering::Acquire;
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn refuses_an_entry_its_own_loop_jumps_back_into() {
        extern "sysv64" fn detour() -> u32 {
            7
        }
        const LOOPS_TO_FOUR: [u8; 15] = [
            0x48, 0x83, 0xEC, 0x28, 0x48, 0x83, 0xFA, 0x1E, 0x75, 0xFA, 0x48, 0x83, 0xC4, 0x28, 0xC3,
        ];
        const LOOPS_TO_EIGHT: [u8; 15] = [
            0x48, 0x83, 0xEC, 0x28, 0x48, 0x83, 0xFA, 0x1E, 0x75, 0xFE, 0x48, 0x83, 0xC4, 0x28, 0xC3,
        ];
        static SLOTS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
        // SAFETY: the code is ours, in memory allocated executable, and nothing else runs it.
        unsafe {
            let (inside, after) = (crate::utils::sys::alloc_exec(64), crate::utils::sys::alloc_exec(64));
            assert!(crate::utils::sys::write_code(inside, &LOOPS_TO_FOUR));
            assert!(crate::utils::sys::write_code(after, &LOOPS_TO_EIGHT));
            let detour = detour as *const () as usize;
            let refused = super::Hook::install(inside, detour, &SLOTS[0]).err().unwrap();
            assert_eq!(
                refused,
                format!("branch at {:#x} targets the patched entry", inside + 8)
            );
            assert_eq!(std::slice::from_raw_parts(inside as *const u8, 15), &LOOPS_TO_FOUR);
            assert_eq!(SLOTS[0].load(Ordering::Relaxed), 0);
            let hook = super::Hook::install(after, detour, &SLOTS[1]).unwrap();
            assert_ne!(std::slice::from_raw_parts(after as *const u8, 15), &LOOPS_TO_EIGHT);
            assert!(hook.remove());
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_failed_hook_takes_the_earlier_ones_of_its_group_with_it() {
        extern "sysv64" fn detour() -> u32 {
            7
        }
        const HOOKABLE: [u8; 16] = [
            0xB8, 0x34, 0x12, 0x00, 0x00, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0xC3, 0x90,
        ];
        const TOO_SHORT: [u8; 6] = [0x6A, 0x01, 0x58, 0xC3, 0x31, 0xC0];
        static SLOTS: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
        // SAFETY: the code is ours, in memory allocated executable, and nothing else runs it.
        unsafe {
            let (first, second) = (crate::utils::sys::alloc_exec(64), crate::utils::sys::alloc_exec(64));
            assert!(crate::utils::sys::write_code(first, &HOOKABLE));
            assert!(crate::utils::sys::write_code(second, &TOO_SHORT));
            let detour = detour as *const () as usize;
            let (position, err) =
                super::Hook::install_all(&[(first, detour, &SLOTS[0]), (second, detour, &SLOTS[1])]).unwrap_err();
            assert_eq!(position, 1);
            assert!(err.starts_with(&format!("hook at {second:#x} failed")), "{err}");
            assert_eq!(std::slice::from_raw_parts(first as *const u8, 16), &HOOKABLE);
            assert_eq!(std::slice::from_raw_parts(second as *const u8, 6), &TOO_SHORT);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn hooks_a_function_shorter_than_the_absolute_jump() {
        extern "sysv64" fn detour(value: u32) -> u32 {
            value + 100
        }
        // Linux Phoenix's 13 byte settings page normalizer, then the start of the function after it.
        const CODE: [u8; 19] = [
            0x89, 0xF8, 0x24, 0x1C, 0x3C, 0x04, 0x6A, 0x01, 0x58, 0x0F, 0x45, 0xC7, 0xC3, 0x31, 0xC0, 0x40, 0x80, 0xFF,
            0x0D,
        ];
        // SAFETY: the code is ours, in memory allocated executable, and every call matches its ABI.
        unsafe {
            let code = crate::utils::sys::alloc_exec(64);
            assert!(crate::utils::sys::write_code(code, &CODE));
            let slot = AtomicUsize::new(0);
            let hook = super::Hook::install(code, detour as *const () as usize, &slot).unwrap();
            assert_eq!(slot.load(Ordering::Acquire), hook.trampoline());
            assert_eq!(std::slice::from_raw_parts((code + 13) as *const u8, 6), &CODE[13..]);
            let hooked: extern "sysv64" fn(u32) -> u32 = std::mem::transmute(code);
            let original: extern "sysv64" fn(u32) -> u32 = std::mem::transmute(hook.trampoline());
            assert_eq!((hooked(8), original(8), original(4)), (108, 8, 1));
            assert!(hook.remove());

            let short = crate::utils::sys::alloc_exec(64);
            assert!(crate::utils::sys::write_code(
                short,
                &[0x6A, 0x01, 0x58, 0xC3, 0x31, 0xC0]
            ));
            assert!(super::Hook::install(short, detour as *const () as usize, &slot).is_err());
            assert_eq!(slot.load(Ordering::Acquire), hook.trampoline());
            assert_eq!(
                std::slice::from_raw_parts(short as *const u8, 6),
                &[0x6A, 0x01, 0x58, 0xC3, 0x31, 0xC0]
            );
        }
    }

    const FAR: u64 = 0x7F12_3456_7000;

    #[derive(Default)]
    struct Run {
        exit: u64,
        regs: [u64; 32],
        loads: Vec<(u32, u64)>,
        copied: Vec<u32>,
    }

    fn run(code: &[u32], regs: [u64; 32], nzcv: u32) -> Run {
        let mut r = Run {
            regs,
            ..Default::default()
        };
        let end = FAR + 4 * code.len() as u64;
        let mut pc = FAR;
        while (FAR..end).contains(&pc) {
            let i = ((pc - FAR) / 4) as usize;
            let w = code[i];
            let (n, t) = (((w >> 5) & 31) as usize, (w & 31) as usize);
            let mut next = pc + 4;
            if w & 0xFF00_0000 == 0x5800_0000 {
                let at = i + ((w >> 5) & 0x7FFFF) as usize;
                r.regs[t] = u64::from(code[at]) | u64::from(code[at + 1]) << 32;
            } else if w & 0xFC00_0000 == 0x1400_0000 {
                next = pc + 4 * u64::from(w & 0x03FF_FFFF);
            } else if w & 0xFFFF_FC1F == 0xD61F_0000 || w & 0xFFFF_FC1F == 0xD63F_0000 {
                if w & 0x0020_0000 != 0 {
                    r.regs[30] = next;
                }
                r.exit = r.regs[n];
                return r;
            } else if w & 0xFF00_0000 == 0x5400_0000 {
                let (nf, z, c, v) = (nzcv & 8 != 0, nzcv & 4 != 0, nzcv & 2 != 0, nzcv & 1 != 0);
                let base = match (w & 0xF) >> 1 {
                    0 => z,
                    1 => c,
                    2 => nf,
                    3 => v,
                    4 => c && !z,
                    5 => nf == v,
                    6 => nf == v && !z,
                    _ => true,
                };
                if base != (w & 1 == 1 && w & 0xF != 0xF) {
                    next = pc + 4 * u64::from((w >> 5) & 0x7FFFF);
                }
            } else if w & 0x7E00_0000 == 0x3400_0000 {
                let value = if w >> 31 == 1 {
                    r.regs[t]
                } else {
                    r.regs[t] & 0xFFFF_FFFF
                };
                if (value == 0) != (w >> 24 & 1 == 1) {
                    next = pc + 4 * u64::from((w >> 5) & 0x7FFFF);
                }
            } else if w & 0x7E00_0000 == 0x3600_0000 {
                let bit = (w >> 31) << 5 | (w >> 19) & 31;
                if (r.regs[t] >> bit & 1 == 0) != (w >> 24 & 1 == 1) {
                    next = pc + 4 * u64::from((w >> 5) & 0x3FFF);
                }
            } else if [
                0xB940_0000,
                0xF940_0000,
                0xB980_0000,
                0xBD40_0000,
                0xFD40_0000,
                0x3DC0_0000,
            ]
            .contains(&(w & 0xFFFF_FC00))
            {
                r.loads.push((w & !(31 << 5), r.regs[n]));
            } else if w & 0xFFC0_0000 == 0x9100_0000 {
                r.regs[t] = r.regs[n] + u64::from((w >> 10) & 0xFFF);
            } else {
                r.copied.push(w);
            }
            pc = next;
        }
        r.exit = pc;
        r
    }

    fn reloc(words: &[u32], from: u64) -> Vec<u32> {
        relocate(words, from).unwrap()
    }

    fn end(code: &[u32]) -> u64 {
        FAR + 4 * code.len() as u64
    }

    #[test]
    fn relocated_address_loads_keep_their_value() {
        let adr = reloc(&[0x10FF_CD8B], 0x1_0005_2A80);
        let r = run(&adr, [0; 32], 0);
        assert_eq!((r.regs[11], r.exit), (0x1_0005_2430, end(&adr)));

        let adrp = reloc(&[0xD006_E220], 0x1_0001_F1B0);
        let r = run(&adrp, [0; 32], 0);
        assert_eq!((r.regs[0], r.exit), (0x1_0DC6_5000, end(&adrp)));
    }

    #[test]
    fn relocated_branches_reach_the_same_target() {
        let b = reloc(&[0x17FF_F76A], 0x1_0001_5298);
        assert_eq!(run(&b, [0; 32], 0).exit, 0x1_0001_3040);

        let bl = reloc(&[0x97FF_FBDB], 0x1_07C0_185C);
        let r = run(&bl, [0; 32], 0);
        assert_eq!((r.exit, r.regs[30]), (0x1_07C0_07C8, end(&bl)));

        let bne = reloc(&[0x5400_0121], 0x1_0002_02E8);
        assert_eq!(run(&bne, [0; 32], 0).exit, 0x1_0002_030C);
        assert_eq!(run(&bne, [0; 32], 0b0100).exit, end(&bne));

        let cbnz = reloc(&[0x3500_0040], 0x1_0002_F1CC);
        let mut regs = [0; 32];
        assert_eq!(run(&cbnz, regs, 0).exit, end(&cbnz));
        regs[0] = 0x1_0000_0000;
        assert_eq!(run(&cbnz, regs, 0).exit, end(&cbnz));
        regs[0] = 5;
        assert_eq!(run(&cbnz, regs, 0).exit, 0x1_0002_F1D4);

        let tbnz = reloc(&[0x3700_0041], 0x1_0001_EDC0);
        regs[1] = 1;
        assert_eq!(run(&tbnz, regs, 0).exit, 0x1_0001_EDC8);
        regs[1] = 2;
        assert_eq!(run(&tbnz, regs, 0).exit, end(&tbnz));
    }

    #[test]
    fn relocated_literal_loads_read_the_same_address() {
        for (word, pc, load, addr) in [
            (0x18FF_FFC3, 0x1_0000_1000, 0xB940_0003, 0x1_0000_0FF8),
            (0x5800_021F, 0x1_0000_1000, 0xF940_001F, 0x1_0000_1040),
            (0x9859_3E32, 0x1_0005_3E98, 0xB980_0012, 0x1_0010_665C),
            (0x1CC9_4C99, 0x1_0005_3EC8, 0xBD40_0019, 0xFFFE_6858),
            (0x5CB0_A9DC, 0x1_000D_6B18, 0xFD40_001C, 0x1_0003_8050),
            (0x9C00_2888, 0x1_0005_3150, 0x3DC0_0008, 0x1_0005_3660),
        ] {
            let code = reloc(&[word], pc);
            let r = run(&code, [0; 32], 0);
            assert_eq!((r.loads, r.exit), (vec![(load, addr)], end(&code)), "{word:#x}");
        }
        assert!(reloc(&[0xD8C5_8E9C], 0x1_0005_3E18).is_empty());
    }

    #[test]
    fn relocated_prologues_continue_after_the_patch() {
        let typing = [0xA9BA_6FFC, 0xA901_67FA, 0xA902_5FF8, 0xA903_57F6];
        let mut code = reloc(&typing, 0x1_0964_25A0);
        assert_eq!(code, typing);
        code.extend(abs_jmp(0x1_0964_25B0));
        let r = run(&code, [0; 32], 0);
        assert_eq!((r.copied, r.exit), (typing.to_vec(), 0x1_0964_25B0));

        let mut code = reloc(&[0xD006_E220, 0x910E_4C00, 0xB00A_1183, 0x911A_4063], 0x1_0001_F1B0);
        code.extend(abs_jmp(0x1_0001_F1C0));
        let r = run(&code, [0; 32], 0);
        assert_eq!(
            (r.regs[0], r.regs[3], r.exit),
            (0x1_0DC6_5393, 0x1_1425_0690, 0x1_0001_F1C0)
        );
    }

    #[test]
    fn refuses_entries_it_cannot_move() {
        assert!(relocate(&[0x3500_0040, 0xD65F_03C0, 0xD100_83FF, 0xA901_7BFD], 0x1_0002_F1CC).is_err());
        assert!(relocate(&[0xD65F_03C0, 0xD503_201F, 0xD503_201F, 0xD503_201F], 0x1000).is_err());
        assert!(relocate(&[0x5400_100E], 0x1000).is_err());
        assert!(relocate(&[0x1800_0000], 0x1000).is_err());

        let lo = 0x1_0000_0000;
        assert_eq!(branch_into(&[0x17FF_FFFD], lo + 20, lo, lo + 16), Some(lo + 20));
        assert_eq!(branch_into(&[0x17FF_FFFB, 0x97FF_FFFA], lo + 20, lo, lo + 16), None);
    }
}
