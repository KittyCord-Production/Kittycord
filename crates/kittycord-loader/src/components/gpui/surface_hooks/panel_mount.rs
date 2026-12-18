use crate::utils::{image::Image, sys};
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind};

pub(super) struct Patch {
    pub(super) site: usize,
    saved: [u8; 5],
    bytes: [u8; 5],
}

impl Patch {
    pub(super) fn plan(image: &Image, site: usize, target: usize, detour: usize) -> Result<Self, String> {
        let saved = image
            .read(site, 5)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("surface original call unavailable")?;
        let bytes = call_patch(image, site, target, detour)?;
        Ok(Self { site, saved, bytes })
    }

    pub(super) unsafe fn apply(&self) -> bool {
        // SAFETY: plan decoded and checked the host's five-byte direct call.
        unsafe { sys::write_code(self.site, &self.bytes) }
    }

    pub(super) unsafe fn restore(&self) -> bool {
        // SAFETY: this is the byte-for-byte original call recorded before installation.
        unsafe { sys::write_code(self.site, &self.saved) }
    }
}

fn call(instruction: &Instruction) -> Option<usize> {
    (instruction.mnemonic() == Mnemonic::Call && instruction.op0_kind() == OpKind::NearBranch64)
        .then(|| instruction.near_branch_target() as usize)
}

fn call_patch(image: &Image, site: usize, original: usize, detour: usize) -> Result<[u8; 5], String> {
    let bytes = image.read(site, 5).ok_or("surface call is outside the image")?;
    let instruction = Decoder::with_ip(64, bytes, site as u64, DecoderOptions::NONE).decode();
    if call(&instruction) != Some(original) || instruction.len() != 5 {
        return Err("surface call changed".into());
    }
    let stub = sys::alloc_exec_near(site, 14);
    let jump = i32::try_from(stub as isize - (site + 5) as isize).map_err(|_| "surface stub out of range")?;
    let mut relay = [0; 14];
    relay[..2].copy_from_slice(&[0xff, 0x25]);
    relay[6..].copy_from_slice(&detour.to_le_bytes());
    if stub == 0 || !unsafe { sys::write_code(stub, &relay) } {
        return Err("surface stub unavailable".into());
    }
    let mut patch = [0xe8, 0, 0, 0, 0];
    patch[1..].copy_from_slice(&jump.to_le_bytes());
    Ok(patch)
}
