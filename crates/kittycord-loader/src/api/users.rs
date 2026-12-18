// Reads users from Phoenix's state store, the way its avatar URL builder does:
// read-lock the store through the client handle, look the id up in the users map,
// fall back to the signed in user, release the lock. See docs/re/avatars.md.

#[cfg(any(windows, target_os = "macos"))]
use std::sync::OnceLock;

#[cfg(target_arch = "x86_64")]
use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
#[cfg(any(windows, target_os = "macos"))]
use serde_json::{Value, json};

#[cfg(target_arch = "x86_64")]
use crate::components::gpui::{abi, call_target};
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::image::{Image, Survivors, choose};

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[derive(PartialEq)]
struct Store {
    read: usize,
    release: usize,
    lookup: usize,
    users: usize,
    current: usize,
}

#[cfg(any(windows, target_os = "macos"))]
static STORE: OnceLock<Option<Store>> = OnceLock::new();

#[cfg(any(windows, target_os = "macos"))]
#[repr(C)]
struct Location {
    file: *const u8,
    len: usize,
    line: u32,
    col: u32,
}

// SAFETY: points at a static string.
#[cfg(any(windows, target_os = "macos"))]
unsafe impl Sync for Location {}

#[cfg(any(windows, target_os = "macos"))]
static LOCATION: Location = Location {
    file: "equicord".as_ptr(),
    len: 8,
    line: 1,
    col: 1,
};

// User record fields, from the avatar URL builder and the display name helper.
#[cfg(any(windows, target_os = "macos"))]
const ID: usize = 0x40;
#[cfg(any(windows, target_os = "macos"))]
const USERNAME: usize = 0x30;
#[cfg(any(windows, target_os = "macos"))]
const GLOBAL_NAME: usize = 0x48;
#[cfg(any(windows, target_os = "macos"))]
const AVATAR: usize = 0x58;

// The store read is the first call after the instruction that loads the
// location, the lookup is the call after it. Both are positions in `addresses`.
fn store_calls(addresses: &[usize], site: usize) -> Option<(usize, usize)> {
    let read = addresses.partition_point(|&call| call < site);
    (read + 1 < addresses.len()).then_some((read, read + 1))
}

fn media_sites(image: &Image) -> Vec<usize> {
    image.column_refs(b"discord-desktop-shared/src/media.rs", 24)
}

fn locate(image: &Image) -> Result<(usize, Store), String> {
    choose(media_sites(image), Survivors::Agree, |site| {
        let builder = image.function_start(site).ok_or("avatar url builder missing")?;
        Ok((builder, store_at(image, site)?))
    })
    .named("avatar url builder")
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn avatar_url_builder(image: &Image) -> Result<usize, String> {
    locate(image).map(|(builder, _)| builder)
}

const MAX_FIELD: usize = 0x10000;

fn store_at(image: &Image, site: usize) -> Result<Store, String> {
    if image.arm64 {
        return store_at_arm64(image, site);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = site;
        Err("x86_64 store locator unavailable on this target".to_owned())
    }
    #[cfg(target_arch = "x86_64")]
    {
        let (args, _) = abi(image);
        let (start, end) = image.function_bounds(site).ok_or("avatar url builder missing")?;
        let code: Vec<Instruction> = Decoder::with_ip(
            64,
            image
                .read(start, end - start)
                .ok_or("avatar url builder outside image")?,
            start as u64,
            DecoderOptions::NONE,
        )
        .into_iter()
        .collect();
        if !code
            .iter()
            .any(|ins| ins.ip() as usize == site && ins.op0_register() == args[2])
        {
            return Err("location is not passed to the store read".to_owned());
        }
        let calls: Vec<(usize, usize)> = code
            .iter()
            .enumerate()
            .filter_map(|(at, ins)| Some((at, call_target(image, ins)?)))
            .collect();
        let addresses: Vec<usize> = calls.iter().map(|&(at, _)| code[at].ip() as usize).collect();
        let (first, second) = store_calls(&addresses, site).ok_or("store calls missing")?;
        let ((read, read_target), (lookup, lookup_target)) = (calls[first], calls[second]);
        // ASM: `lea reg, [frame+d]`, `mov arg0, reg`, read, then `mov store, [reg]`, and the release takes `lea arg0, [frame+d]`. The frame is rbp on Windows and rsp on Linux.
        let (slot, frame, guard) = code[..read]
            .iter()
            .rev()
            .find(|ins| ins.mnemonic() == Mnemonic::Lea && matches!(ins.memory_base(), Register::RBP | Register::RSP))
            .map(|ins| (ins.op0_register(), ins.memory_base(), ins.memory_displacement64()))
            .ok_or("store guard missing")?;
        let (_, release) = calls
            .iter()
            .find(|&&(at, _)| {
                at > lookup
                    && code[at - 1].mnemonic() == Mnemonic::Lea
                    && code[at - 1].op0_register() == args[0]
                    && code[at - 1].memory_base() == frame
                    && code[at - 1].memory_displacement64() == guard
            })
            .copied()
            .ok_or("store release missing")?;
        let store = code[read + 1..lookup]
            .iter()
            .find(|ins| {
                ins.code() == Code::Mov_r64_rm64
                    && ins.op1_kind() == OpKind::Memory
                    && ins.memory_index() == Register::None
                    && (ins.memory_base() == slot && ins.memory_displacement64() == 0
                        || ins.memory_base() == frame && ins.memory_displacement64() == guard)
            })
            .map(|ins| ins.op0_register());
        let field = |ins: &Instruction| (ins.memory_displacement64() as usize) < MAX_FIELD;
        let users = code[..lookup]
            .iter()
            .rev()
            .find(|ins| ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == args[0])
            .filter(|ins| Some(ins.memory_base()) == store && ins.memory_index() == Register::None && field(ins))
            .map(|ins| ins.memory_displacement64() as usize)
            .ok_or("users map missing")?;
        let current = code[lookup..]
            .iter()
            .find(|ins| {
                ins.code() == Code::Cmp_rm32_imm8
                    && ins.op0_kind() == OpKind::Memory
                    && ins.immediate8() == 2
                    && Some(ins.memory_base()) == store
                    && ins.memory_index() == Register::None
                    && field(ins)
            })
            .map(|ins| ins.memory_displacement64() as usize)
            .ok_or("signed in user missing")?;
        Ok(Store {
            read: read_target,
            release,
            lookup: lookup_target,
            users,
            current,
        })
    }
}

fn store_at_arm64(image: &Image, site: usize) -> Result<Store, String> {
    let (start, end) = image.function_bounds(site).ok_or("avatar url builder missing")?;
    let bytes = image
        .read(start, end - start)
        .ok_or("avatar url builder outside image")?;
    let insns: Vec<(usize, u32, Ins)> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let at = start + i * 4;
            let word = u32::from_le_bytes(*chunk);
            (at, word, arm64::decode(word, at))
        })
        .collect();
    let site_idx = insns
        .iter()
        .position(|&(at, _, _)| at == site)
        .ok_or("location site missing")?;
    // The Location goes into x1 (when sret is x8) or x2 (when sret is x0).
    let mut loc_reg = match insns[site_idx].2 {
        Ins::Adrp { rd, .. } | Ins::Adr { rd, .. } => rd,
        _ => return Err("location is not an address load".to_owned()),
    };
    let calls: Vec<(usize, usize)> = insns
        .iter()
        .enumerate()
        .filter_map(|(i, &(_, _, ins))| match ins {
            Ins::Bl(target) if !(start..end).contains(&target) => Some((i, target)),
            _ => None,
        })
        .collect();
    let addresses: Vec<usize> = calls.iter().map(|&(i, _)| insns[i].0).collect();
    let (first, second) = store_calls(&addresses, site).ok_or("store calls missing")?;
    let (read, read_target) = calls[first];
    // Newer builds reach the store through `ldr xN, [x0]; add x0, xN, #header; ret` each time they read it.
    let deref = image.read(calls[second].1, 12).and_then(|bytes| {
        let [load, add, ret] =
            [0, 4, 8].map(|at| arm64::decode(u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()), at));
        match (load, add, ret) {
            (
                Ins::Load {
                    rt,
                    rn: 0,
                    offset: 0,
                    size: 8,
                    mode: Addressing::Offset,
                    simd: false,
                },
                Ins::Add {
                    rd: 0,
                    rn,
                    imm,
                    flags: false,
                },
                Ins::Ret,
            ) if rn == rt && imm >= 0 => Some((calls[second].1, imm as usize)),
            _ => None,
        }
    });
    let is_deref = |target: usize| deref.is_some_and(|(function, _)| function == target);
    let &(lookup, lookup_target) = calls[second..]
        .iter()
        .find(|&&(_, target)| !is_deref(target))
        .ok_or("store lookup missing")?;
    for &(_, _, ins) in &insns[site_idx + 1..read] {
        match ins {
            Ins::Add {
                rd, rn, flags: false, ..
            } if rn == loc_reg => loc_reg = rd,
            Ins::MovReg { rd, rm } if rm == loc_reg => loc_reg = rd,
            _ => {}
        }
    }
    if loc_reg != 1 && loc_reg != 2 {
        return Err("location is not passed to the store read".to_owned());
    }
    // Guard buffer address passed in x8 (sret) or x0 via `add/sub reg, sp/x29, #imm`.
    let (slot, frame, guard) = insns[..read]
        .iter()
        .rev()
        .find_map(|&(_, _, ins)| match ins {
            Ins::Add {
                rd,
                rn: rn @ (29 | 31),
                imm,
                flags: false,
            } if rd == 8 || rd == 0 || rd >= 19 => Some((rd, rn, imm)),
            _ => None,
        })
        .ok_or("store guard missing")?;
    // Release is a call after lookup that takes `add/sub x0, frame, guard` (either directly
    // or through an LLVM outlined 2-instruction `add x0, frame, #guard; b release` helper).
    let release = calls
        .iter()
        .filter(|&&(at, target)| at > lookup && !is_deref(target))
        .find_map(|&(at, target)| {
            let direct = insns[at.saturating_sub(4)..at].iter().any(|&(_, _, ins)| match ins {
                Ins::Add {
                    rd: 0,
                    rn,
                    imm,
                    flags: false,
                } => rn == frame && imm == guard,
                Ins::MovReg { rd: 0, rm } => rm == slot,
                _ => false,
            });
            if direct {
                return Some(target);
            }
            // Check for outlined `add x0, frame, #guard; b release`.
            let (from, to) = image.function_bounds(target).filter(|&(from, _)| from == target)?;
            if to - from > 16 {
                return None;
            }
            let stub: Vec<Ins> = image
                .read(from, to - from)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(i, c)| arm64::decode(u32::from_le_bytes(*c), from + i * 4))
                .collect();
            let sets_guard = stub.iter().any(|&ins| {
                matches!(
                    ins,
                    Ins::Add {
                        rd: 0,
                        rn,
                        imm,
                        flags: false,
                    } if rn == frame && imm == guard
                )
            });
            if sets_guard
                && let Some(&Ins::B(dest)) = stub.last()
                && !(from..to).contains(&dest)
            {
                return Some(dest);
            }
            None
        })
        .ok_or("store release missing")?;
    // Between read and lookup, Phoenix loads `store = guard[0]` (`ldr reg, [frame, #guard]` or `[slot]`).
    let store = insns[read + 1..lookup].iter().find_map(|&(_, _, ins)| match ins {
        Ins::Load {
            rt,
            rn,
            offset,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        } if (rn == frame && offset == guard) || (rn == slot && offset == 0) => Some(rt),
        _ => None,
    });
    let mut store_regs: Vec<(u8, usize)> = store.into_iter().map(|r| (r, 0)).collect();
    store_regs.extend(deref.map(|(_, header)| (0, header)));
    for &(_, _, ins) in &insns[read + 1..lookup] {
        if let Ins::MovReg { rd, rm } = ins
            && let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rm)
            && !store_regs.iter().any(|&(r, _)| r == rd)
        {
            store_regs.push((rd, base_off));
        }
    }
    // `users` map pointer is passed to `lookup` in x0 via `add x0, store, #users` (or `mov wN, #users; add x0, store, xN`).
    let mut imm_regs = [0u64; 32];
    let mut users = None;
    for &(_, _, ins) in &insns[read + 1..lookup] {
        match ins {
            Ins::Mov { rd, imm } if rd < 31 => imm_regs[rd as usize] = imm,
            Ins::Movk { rd, imm, shift } if rd < 31 => {
                let r = rd as usize;
                imm_regs[r] = (imm_regs[r] & !(0xffffu64 << shift)) | (u64::from(imm) << shift);
            }
            Ins::Add {
                rd: 0,
                rn,
                imm,
                flags: false,
            } if imm >= 0 => {
                if let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rn) {
                    let off = base_off + imm as usize;
                    if off < MAX_FIELD {
                        users = Some(off);
                    }
                }
            }
            Ins::AddReg {
                rd: 0,
                rn,
                rm,
                sub: false,
                flags: false,
                ..
            } if rm < 31 => {
                if let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rn) {
                    let off = base_off + imm_regs[rm as usize] as usize;
                    if off < MAX_FIELD {
                        users = Some(off);
                    }
                }
            }
            _ => {}
        }
    }
    let users = users.ok_or("users map missing")?;
    // After lookup, Phoenix checks the signed-in user discriminant `!= 2`:
    // e.g. `add x8, store, #0x8000; ldr x9, [x8, #0xee0]; cmp x9, #2`.
    let mut current = None;
    let mut loaded_from: [Option<usize>; 32] = [None; 32];
    for &(_, _, ins) in &insns[lookup..] {
        match ins {
            Ins::MovReg { rd, rm } => {
                if let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rm) {
                    store_regs.retain(|&(r, _)| r != rd);
                    store_regs.push((rd, base_off));
                }
            }
            Ins::Add {
                rd,
                rn,
                imm,
                flags: false,
            } if rd < 31 && imm >= 0 => {
                if let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rn) {
                    let off = base_off + imm as usize;
                    if off < MAX_FIELD {
                        store_regs.retain(|&(r, _)| r != rd);
                        store_regs.push((rd, off));
                    }
                }
            }
            Ins::Load {
                rt,
                rn,
                offset,
                size: 8 | 4 | 1,
                mode: Addressing::Offset,
                simd: false,
            } if offset >= 0 && rt < 31 => {
                if let Some(&(_, base_off)) = store_regs.iter().find(|&&(r, _)| r == rn) {
                    let off = base_off + offset as usize;
                    if off < MAX_FIELD {
                        loaded_from[rt as usize] = Some(off);
                    }
                }
            }
            Ins::Add {
                rd: 31,
                rn,
                imm: -2,
                flags: true,
            } if rn < 31 => {
                if let Some(off) = loaded_from[rn as usize] {
                    current = Some(off);
                    break;
                }
            }
            _ => {}
        }
    }
    let current = current.ok_or("signed in user missing")?;
    Ok(Store {
        read: read_target,
        release,
        lookup: lookup_target,
        users,
        current,
    })
}

#[cfg(any(windows, target_os = "macos"))]
unsafe fn text(field: *const u8) -> Option<String> {
    let inner = field.cast::<usize>().read_unaligned();
    let len = field.add(8).cast::<usize>().read_unaligned();
    (inner != 0)
        .then(|| String::from_utf8_lossy(std::slice::from_raw_parts((inner + 0x10) as *const u8, len)).into_owned())
}

// Locates the store off the UI thread, so the first lookup from a render is cheap.
#[cfg(any(windows, target_os = "macos"))]
pub fn prepare(host: &Image) {
    store(Some(host));
}

#[cfg(any(windows, target_os = "macos"))]
fn store(host: Option<&Image>) -> Option<&'static Store> {
    STORE
        .get_or_init(|| {
            let owned;
            let image = match host {
                Some(image) => Some(image),
                None => {
                    owned = Image::host();
                    owned.as_ref()
                }
            };
            let store = image.ok_or("host image not found".to_owned()).and_then(|image| {
                let res = locate(image).map(|(_, store)| store);
                if host.is_none() {
                    image.release_tables();
                    crate::utils::sys::release_memory_pressure();
                }
                res
            });
            if let Err(err) = &store {
                crate::log(&format!("users: store unavailable: {err}"));
            }
            store.ok()
        })
        .as_ref()
}

// None before Phoenix has a client, or when the user is not cached.
#[cfg(any(windows, target_os = "macos"))]
pub fn get(id: u64) -> Option<Value> {
    let client = crate::api::rest::core();
    if client == 0 {
        return None;
    }
    let store = store(None)?;
    // SAFETY: the same calls the avatar URL builder makes. The guard holds the read
    // lock until release, and the record is only read while it is held.
    unsafe {
        let mut guard = [0usize; 4];
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            store.read,
            guard.as_mut_ptr().cast(),
            [
                &client as *const usize as usize,
                &LOCATION as *const Location as usize,
                0,
                0,
                0,
                0,
                0,
                0,
            ],
        );
        #[cfg(not(target_arch = "aarch64"))]
        {
            let read: extern "C" fn(*mut usize, *const usize, *const Location) = std::mem::transmute(store.read);
            read(guard.as_mut_ptr(), &client, &LOCATION);
        }
        let base = guard[0];
        let lookup: extern "C" fn(usize, *const u64) -> usize = std::mem::transmute(store.lookup);
        let mut record = lookup(base + store.users, &id);
        if record == 0 && ((base + store.current) as *const u64).read_unaligned() != 2 {
            record = base + store.current;
        }
        let user = (record != 0 && ((record + ID) as *const u64).read_unaligned() == id).then(|| {
            let field = |at: usize| text((record + at) as *const u8);
            json!({
                "id": id.to_string(),
                "username": field(USERNAME),
                "globalName": field(GLOBAL_NAME),
                "avatar": field(AVATAR),
            })
        });
        let release: extern "C" fn(*mut usize) = std::mem::transmute(store.release);
        release(guard.as_mut_ptr());
        user
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn the_store_calls_are_the_two_after_the_location_is_loaded() {
        let calls = [0x1010, 0x1040, 0x1080, 0x10c0];
        assert_eq!(super::store_calls(&calls, 0x1000), Some((0, 1)));
        assert_eq!(super::store_calls(&calls, 0x1020), Some((1, 2)));
        assert_eq!(super::store_calls(&calls, 0x1041), Some((2, 3)));
        assert_eq!(super::store_calls(&calls, 0x1090), None);
        assert_eq!(super::store_calls(&calls, 0x2000), None);
    }

    #[test]
    fn locates_the_store_calls_of_the_avatar_url_builder() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (builder, store) = super::locate(&image).unwrap();
            assert_ne!(store.users, store.current, "{variable}");
            let mut pins = Pins::open(&image, "users.avatar_url");
            pins.address("builder", builder);
            pins.address("store.read", store.read);
            pins.address("store.lookup", store.lookup);
            pins.address("store.release", store.release);
            pins.pin("store.users_offset", Offset(store.users));
            pins.pin("store.current_offset", Offset(store.current));
        }
    }

    #[test]
    fn every_media_site_gives_the_store_or_a_named_refusal() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let mut sites = super::media_sites(&image);
            sites.sort_unstable();
            let (mut agree, mut refused) = (Vec::new(), std::collections::BTreeMap::<String, Vec<usize>>::new());
            for site in sites {
                match super::store_at(&image, site) {
                    Ok(_) => agree.push(site),
                    Err(reason) => refused.entry(reason.replace(' ', "_")).or_default().push(site),
                }
            }
            assert!(
                refused.contains_key("users_map_missing"),
                "{variable}: no media site is refused for a missing users map."
            );
            let mut pins = Pins::open(&image, "users.media_sites");
            pins.addresses("store", agree);
            for (reason, sites) in refused {
                pins.addresses(&format!("refused.{reason}"), sites);
            }
        }
    }
}
