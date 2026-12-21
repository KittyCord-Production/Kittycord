use iced_x86::{Decoder, DecoderOptions, FlowControl, Mnemonic, OpKind, Register};

use crate::utils::arm64::{self, Ins};
use crate::utils::image::Image;

// No file I/O, so it is safe to call from the entry point under the loader lock.
pub fn open(image: &Image) -> String {
    access_gate(image)
}

fn access_gate(image: &Image) -> String {
    const ALLOWED: &[u8] = &[0xB0, 0x02, 0xC3]; // mov al,2; ret
    const ALLOWED_ARM64: &[u8] = &[0x40, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6]; // mov w0,#2; ret

    let target = match access(image) {
        Ok(target) => target,
        Err(error) => return error,
    };
    // SAFETY: target starts the access function, inside this image's code.
    if unsafe { image.write(target, if image.arm64 { ALLOWED_ARM64 } else { ALLOWED }) } {
        format!("access gate: opened (access fn at {target:#x})")
    } else {
        format!("access gate: found fn at {target:#x} but could not patch it")
    }
}

fn access(image: &Image) -> Result<usize, String> {
    let refs: Vec<usize> = image
        .find(b"access gate shown blocked")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [lea] = refs.as_slice() else {
        return Err(format!("access gate: blocked string not unique ({} refs)", refs.len()));
    };
    let Some((start, end)) = image.function_bounds(*lea) else {
        return Err(format!("access gate: no function around {lea:#x}"));
    };
    let calls = image.calls_in(start, end);
    let mut found = Vec::new();
    // Builds that inline the wrapper compare the access fn's result in the blocked function itself.
    let wrappers = calls
        .iter()
        .filter_map(|&(_, wrapper)| image.function_bounds(wrapper).filter(|&(from, _)| from == wrapper));
    for (from, to) in std::iter::once((start, end)).chain(wrappers) {
        for (site, target) in image.calls_in(from, to) {
            if !calls.iter().any(|&(_, called)| called == target) {
                continue;
            }
            let compares = if image.arm64 {
                let word = |at: usize| {
                    image.read(at, 4).map_or(Ins::Other, |word| {
                        arm64::decode(u32::from_le_bytes(word.try_into().unwrap()), at)
                    })
                };
                // The outliner can move `and w8, w0, #0xff; cmp w8, #2` into a shared helper.
                let mut at = match word(site + 4) {
                    Ins::Bl(helper) => helper,
                    _ => site + 4,
                };
                let mut register = 0;
                loop {
                    match word(at) {
                        Ins::And { rd, rn, imm: 0xff } if rn == register => register = rd,
                        Ins::Add {
                            rd: 31,
                            rn,
                            imm: -2,
                            flags: true,
                        } if rn == register => break true,
                        // Newer builds test the low bit of the verdict in a helper, 2 still clears it.
                        Ins::Bl(helper) if register == 0 && at > site + 4 => at = helper.wrapping_sub(4),
                        Ins::And { rn: 0, imm: 1, .. } if register == 0 && word(at + 4) == Ins::Ret => break true,
                        _ => break false,
                    }
                    at += 4;
                }
            } else {
                image.read(site, 20).is_some_and(|code| {
                    let mut decoder = Decoder::with_ip(64, code, site as u64, DecoderOptions::NONE);
                    let _call = decoder.decode();
                    let compare = decoder.decode();
                    let branch = decoder.decode();
                    compare.mnemonic() == Mnemonic::Cmp
                        && compare.op0_register() == Register::AL
                        && compare.op1_kind() == OpKind::Immediate8
                        && compare.immediate8() == 2
                        && branch.flow_control() == FlowControl::ConditionalBranch
                })
            };
            if compares {
                found.push(target);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let [target] = found.as_slice() else {
        return Err(format!("access gate: access fn not unique ({} matches)", found.len()));
    };
    Ok(*target)
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_the_access_fn() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let access = super::access(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            Pins::open(&image, "gate").address("access", access);
        }
    }
}
