use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind};

use super::locate::{x86_code, x86_entry};
use crate::api::settings_model;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Holder, Test, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

static CODEC_OFFERS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static H264_FORCED_BIT: AtomicUsize = AtomicUsize::new(0);
static FLAGS_BY_REFERENCE: AtomicBool = AtomicBool::new(false);

const CAP_SIZE: usize = 0x68;

#[repr(C)]
struct CodecCaps {
    cap: usize,
    ptr: *const [u8; CAP_SIZE],
    len: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct CodecOffers {
    pub build: usize,
    pub h264_forced_bit: usize,
    pub flags_by_reference: bool,
}

pub fn locate_streaming_codec_disabler(image: &Image) -> Result<CodecOffers, String> {
    let mut builders = BTreeSet::new();
    for at in image.find(b"H.265 / HEVC") {
        for name in at.saturating_sub(0x20)..at {
            for site in image.lea_refs(name) {
                let Some((start, end)) = image.function_bounds(site) else {
                    continue;
                };
                let loads = flow::addresses(image, start, end);
                if [b"opus".as_slice(), b"audio", b"video"].iter().all(|text| {
                    loads
                        .iter()
                        .any(|&(_, target)| image.read(target, text.len()) == Some(*text))
                }) {
                    builders.insert(start);
                }
            }
        }
    }
    if builders.is_empty() && !image.arm64 {
        // Canary writes the short names into the allocation as immediates.
        for site in image.find_code(b"opus").unwrap_or_default() {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let body = image.read(start, end - start).unwrap_or_default();
            if [b"audi", b"vide", b"H264"]
                .iter()
                .all(|text| body.windows(4).any(|word| word == *text))
            {
                builders.insert(start);
            }
        }
    }
    if builders.is_empty() && image.arm64 {
        for site in image
            .literal_slice_refs(b"AV1")
            .into_iter()
            .flat_map(|names| image.lea_refs(names))
        {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let mut stored = BTreeSet::new();
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Store { src, .. } = insn.op
                    && let Value::Constant(value) = state.operand(src)
                {
                    stored.insert(value);
                }
                ControlFlow::Continue(())
            });
            if [b"opus", b"audi", b"vide"]
                .iter()
                .all(|text| stored.contains(&u64::from(u32::from_le_bytes(**text))))
            {
                builders.insert(start);
            }
        }
    }
    let builders: Vec<usize> = builders.into_iter().collect();
    let [build] = builders[..] else {
        return Err(format!("build_codec_offers not unique ({} matches)", builders.len()));
    };
    let (start, end) = image.function_bounds(build).ok_or("build_codec_offers has no bounds")?;
    let bt = if image.arm64 {
        None
    } else {
        x86_code(image, start, end)
            .iter()
            .find(|ins| ins.mnemonic() == Mnemonic::Bt && ins.op1_kind() == OpKind::Immediate8)
            .map(|ins| ins.immediate8() as usize)
            .filter(|&bit| bit < 64)
    };
    let (h264_forced_bit, flags_by_reference) = if let Some(bit) = bt {
        (bit, false)
    } else {
        let h264 = u64::from(u32::from_le_bytes(*b"H264"));
        let mut flag = None;
        flow::walk_with_output(image, start, end, |insn, state| {
            match state.test(insn) {
                Some(Test {
                    lhs:
                        Value::Loaded {
                            from: Holder::Argument(1),
                            offset: offset @ 0..16,
                            size: 1,
                        },
                    ..
                }) => flag = Some((offset as usize * 8, true)),
                Some(Test {
                    lhs: Value::Argument(1),
                    rhs: Value::Constant(mask),
                    and: true,
                    ..
                }) if mask.is_power_of_two() => flag = Some((mask.trailing_zeros() as usize, false)),
                Some(Test {
                    rhs: Value::Constant(name),
                    ..
                }) if name == h264 => return flag.map_or(ControlFlow::Continue(()), ControlFlow::Break),
                _ => {}
            }
            ControlFlow::Continue(())
        })
        .ok_or("build_codec_offers tests no forced H264 bit")?
    };
    Ok(CodecOffers {
        build: x86_entry(image, build, 3)?,
        h264_forced_bit,
        flags_by_reference,
    })
}

fn filtered_caps(caps: *const CodecCaps) -> Option<(Vec<[u8; CAP_SIZE]>, bool)> {
    if caps.is_null() || !settings_model::get_or("plugins.StreamingCodecDisabler.enabled", false) {
        return None;
    }
    let disabled: Vec<&[u8]> = [
        ("disableAv1Codec", b"AV1".as_slice()),
        ("disableH265Codec", b"H265"),
        ("disableH264Codec", b"H264"),
        ("disableVP8Codec", b"VP8"),
        ("disableVP9Codec", b"VP9"),
    ]
    .into_iter()
    .filter(|(key, _)| settings_model::get_or(&format!("plugins.StreamingCodecDisabler.{key}"), false))
    .map(|(_, name)| name)
    .collect();
    if disabled.is_empty() {
        return None;
    }
    // SAFETY: `caps` is the builder's borrowed Vec of 0x68-byte codec capabilities.
    let caps = unsafe { &*caps };
    if caps.ptr.is_null() || caps.len > 64 {
        return None;
    }
    // SAFETY: the Vec holds `len` initialized entries.
    let entries = unsafe { std::slice::from_raw_parts(caps.ptr, caps.len) };
    let name = |entry: &[u8; CAP_SIZE]| -> &[u8] {
        let ptr = usize::from_le_bytes(entry[8..16].try_into().unwrap_or_default());
        let len = usize::from_le_bytes(entry[16..24].try_into().unwrap_or_default());
        if ptr == 0 || len > 16 {
            return &[];
        }
        // SAFETY: bytes 8..24 of a codec capability are its name's pointer and length.
        unsafe { std::slice::from_raw_parts(ptr as *const u8, len) }
    };
    let mut kept: Vec<[u8; CAP_SIZE]> = entries
        .iter()
        .filter(|entry| !disabled.contains(&name(entry)))
        .copied()
        .collect();
    if kept.is_empty() {
        kept = entries.iter().filter(|entry| name(entry) == b"VP8").copied().collect();
    }
    if kept.is_empty() {
        return None;
    }
    Some((kept, disabled.contains(&b"H264".as_slice())))
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn codec_offers_detour(out: *mut u8, caps: *const CodecCaps, flags: u64) -> *mut u8 {
    // SAFETY: the trampoline is set before the hook is written and keeps the builder's signature.
    let orig: extern "C-unwind" fn(*mut u8, *const CodecCaps, u64) -> *mut u8 =
        unsafe { std::mem::transmute(CODEC_OFFERS_TRAMP.load(Ordering::Acquire)) };
    let Some((kept, no_h264)) = filtered_caps(caps) else {
        return orig(out, caps, flags);
    };
    let header = CodecCaps {
        cap: kept.len(),
        ptr: kept.as_ptr(),
        len: kept.len(),
    };
    let bit = H264_FORCED_BIT.load(Ordering::Relaxed);
    let mut copy = [0u8; 16];
    let flags = match (no_h264, FLAGS_BY_REFERENCE.load(Ordering::Relaxed)) {
        (false, _) => flags,
        (true, false) => flags & !(1u64 << bit),
        (true, true) => {
            // SAFETY: `flags` points at the caller's flag struct on its stack, which spans the forced byte.
            unsafe { std::ptr::copy_nonoverlapping(flags as *const u8, copy.as_mut_ptr(), 16) };
            copy[bit / 8] = 0;
            copy.as_ptr() as u64
        }
    };
    orig(out, &header, flags)
}

#[cfg(target_arch = "aarch64")]
extern "C" fn codec_offers_detour(caps: *const CodecCaps, flags: usize, sret_out: *mut u8) {
    let tramp = CODEC_OFFERS_TRAMP.load(Ordering::Acquire);
    let bit = H264_FORCED_BIT.load(Ordering::Relaxed);
    let Some((kept, no_h264)) = filtered_caps(caps) else {
        // SAFETY: the trampoline keeps the builder's signature, the sret buffer is passed through.
        unsafe { arm64::call_sret(tramp, sret_out, [caps as usize, flags, 0, 0, 0, 0, 0, 0]) };
        return;
    };
    let header = CodecCaps {
        cap: kept.len(),
        ptr: kept.as_ptr(),
        len: kept.len(),
    };
    let mut copy = [0u8; 16];
    let flags = match (no_h264, FLAGS_BY_REFERENCE.load(Ordering::Relaxed)) {
        (false, _) => flags,
        (true, false) => flags & !(1 << bit),
        (true, true) => {
            // SAFETY: `flags` points at the caller's flag struct on its stack, which spans the forced byte.
            unsafe { std::ptr::copy_nonoverlapping(flags as *const u8, copy.as_mut_ptr(), 16) };
            copy[bit / 8] = 0;
            copy.as_ptr() as usize
        }
    };
    // SAFETY: as above, with a filtered capability list and flag copy that outlive the call.
    unsafe {
        arm64::call_sret(
            tramp,
            sret_out,
            [&header as *const CodecCaps as usize, flags, 0, 0, 0, 0, 0, 0],
        )
    };
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_codec_offers_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_codec_offers_entry}",
    ".p2align 2",
    "{eq_codec_offers_entry}:",
    "    mov x2, x8",
    "    b {detour}",
    detour = sym codec_offers_detour,
    eq_codec_offers_entry = sym eq_codec_offers_entry,
);

pub fn install(image: &Image) -> String {
    #[cfg(target_arch = "aarch64")]
    let detour = eq_codec_offers_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = codec_offers_detour as *const () as usize;
    match locate_streaming_codec_disabler(image) {
        Ok(found) => {
            H264_FORCED_BIT.store(found.h264_forced_bit, Ordering::Relaxed);
            FLAGS_BY_REFERENCE.store(found.flags_by_reference, Ordering::Relaxed);
            // SAFETY: `found.build` starts the codec offer builder and the detour keeps its signature.
            match unsafe { Hook::install(found.build, detour, &CODEC_OFFERS_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "StreamingCodecDisabler: hooked build_codec_offers at {:#x}",
                        found.build - image.base
                    )
                }
                Err(e) => format!("StreamingCodecDisabler: hook failed: {e}"),
            }
        }
        Err(e) => format!("StreamingCodecDisabler: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Index, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let found = locate_streaming_codec_disabler(&image).ok();
            let mut pins = Pins::open(&image, "streaming_codec_disabler");
            pins.pin("build_video_codec_offers", found.map(|f| at(f.build)));
            pins.pin("h264_forced_bit", found.map(|f| Index(f.h264_forced_bit)));
        }
    }
}
