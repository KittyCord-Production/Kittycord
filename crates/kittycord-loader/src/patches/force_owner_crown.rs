use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{Code, Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_code};
use crate::api::{settings_model, state};
use crate::plugin_api::member_list_decorators;
use crate::utils::arguments::{self, Abi};
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static TRAMPOLINES: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static USER_ID: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static IS_OWNER: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static PROPS_FIRST: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct Targets {
    pub rows: Vec<Row>,
    pub props_first: bool,
}

// The rows of a role's popout take other props than the rows of a member list.
#[derive(Debug, Clone)]
pub struct Row {
    pub at: usize,
    pub user_id: usize,
    pub is_owner: usize,
}

fn x86_offsets(image: &Image, props: Register, start: usize, site: usize) -> Option<(usize, usize)> {
    let code = x86_code(image, start, site);
    let frame = |ins: &iced_x86::Instruction| {
        matches!(ins.memory_base(), Register::RBP | Register::RSP) && ins.memory_index() == Register::None
    };
    let tail = &code[code.len().saturating_sub(32)..];
    let slot = tail.iter().enumerate().rev().find_map(|(i, test)| {
        if test.code() == Code::Cmp_rm8_imm8
            && test.op0_kind() == OpKind::Memory
            && frame(test)
            && test.immediate8() == 0
        {
            return Some(test.memory_displacement64());
        }
        if test.mnemonic() != Mnemonic::Test
            || test.op0_kind() != OpKind::Register
            || test.op1_kind() != OpKind::Register
            || test.op0_register() != test.op1_register()
        {
            return None;
        }
        let reg = test.op0_register().full_register();
        let load = tail[..i].iter().rev().find(|ins| {
            ins.op_count() > 0 && ins.op0_kind() == OpKind::Register && ins.op0_register().full_register() == reg
        })?;
        (matches!(load.code(), Code::Mov_r8_rm8 | Code::Movzx_r32_rm8) && frame(load))
            .then(|| load.memory_displacement64())
    })?;
    let mut loaded: HashMap<Register, usize> = HashMap::new();
    let mut user_id = None;
    for ins in code.iter().take(160) {
        let from_props = ins.op_count() > 1
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == props
            && ins.memory_index() == Register::None;
        match ins.code() {
            Code::Mov_r8_rm8 | Code::Movzx_r32_rm8 if from_props => {
                loaded.insert(ins.op0_register().full_register(), ins.memory_displacement64() as usize);
            }
            Code::Mov_r64_rm64 if from_props && ins.memory_displacement64() >= 0x100 => {
                user_id.get_or_insert(ins.memory_displacement64() as usize);
            }
            Code::Mov_rm8_r8 if frame(ins) && ins.memory_displacement64() == slot => {
                return Some((user_id?, *loaded.get(&ins.op1_register().full_register())?));
            }
            _ if ins.op_count() > 0
                && ins.op0_kind() == OpKind::Register
                && ins.op0_register().full_register() == props =>
            {
                return None;
            }
            _ => {}
        }
    }
    None
}

fn arm64_offsets(image: &Image, start: usize, site: usize) -> Option<(usize, usize)> {
    let words: Vec<u32> = image
        .read(start, site.checked_sub(start)?)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|w| u32::from_le_bytes(*w))
        .collect();
    let code: Vec<Ins> = words
        .iter()
        .enumerate()
        .map(|(i, &w)| arm64::decode(w, start + i * 4))
        .collect();
    let skipped = code.len().saturating_sub(10);
    let tail = &code[skipped..];
    let slot = tail.iter().enumerate().rev().find_map(|(i, ins)| {
        let Ins::Cbz { rt, .. } = *ins else {
            return None;
        };
        tail[..i].iter().rev().find_map(|ins| match *ins {
            Ins::Load {
                rt: r,
                rn: 31 | 29,
                offset,
                ..
            } if r == rt => Some(offset),
            _ => None,
        })
    });
    let mut loaded = [None; 32];
    let mut user_id = None;
    for (at, ins) in code.iter().enumerate().take(160) {
        match *ins {
            Ins::Load {
                rt,
                rn: 0,
                offset,
                size,
                simd: false,
                ..
            } if rt != 0 => {
                loaded[rt as usize] = (size == 1).then_some((offset as usize, at));
                if size == 8 && offset >= 0x100 {
                    user_id.get_or_insert(offset as usize);
                }
            }
            Ins::Store {
                rt,
                rn: 31 | 29,
                offset,
                simd: false,
                ..
            } if Some(offset) == slot => {
                return Some((user_id?, loaded[rt as usize]?.0));
            }
            Ins::MovReg { rd: 0, .. } | Ins::Add { rd: 0, .. } | Ins::Load { rt: 0, simd: false, .. } => break,
            _ => {}
        }
    }
    if slot.is_some() {
        return None;
    }
    let flag = tail.iter().enumerate().rev().find_map(|(i, ins)| {
        let Ins::Cbz { rt: rt @ 19..=28, .. } = *ins else {
            return None;
        };
        let (offset, at) = loaded[rt as usize]?;
        words
            .get(at + 1..skipped + i)?
            .iter()
            .all(|&word| !arm64::writes_gpr(word, rt))
            .then_some(offset)
    })?;
    Some((user_id?, flag))
}

pub(super) fn member_row_calls(image: &Image) -> Result<Vec<(usize, usize)>, String> {
    let helpers = functions_referencing(image, b"GROUP_OWNER");
    let [helper] = helpers.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!("owner crown not unique ({} matches)", helpers.len()));
    };
    let sites = if image.arm64 || !image.call_refs(helper).is_empty() {
        image.call_refs(helper)
    } else {
        image.callers(helper)
    };
    if sites.is_empty() || sites.len() > TRAMPOLINES.len() {
        return Err(format!("owner crown has {} callers", sites.len()));
    }
    sites
        .into_iter()
        .map(|site| {
            let row = image
                .function_start(site)
                .ok_or_else(|| format!("owner crown call at {:#x} has no function", site - image.base))?;
            Ok((row, site))
        })
        .collect()
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    let sites = member_row_calls(image)?;
    let abi = arguments::abi(image).map_err(|r| r.describe("owner crown"))?;
    let mut rows = Vec::new();
    let mut order = None;
    for (row, site) in sites {
        let found = match abi {
            Abi::Arm64 => arm64_offsets(image, row, site).map(|found| (found, false)),
            Abi::Win64 => x86_offsets(image, Register::RDX, row, site)
                .map(|found| (found, false))
                .or_else(|| x86_offsets(image, Register::RCX, row, site).map(|found| (found, true))),
            Abi::SysV => x86_offsets(image, Register::RSI, row, site)
                .map(|found| (found, false))
                .or_else(|| x86_offsets(image, Register::RDI, row, site).map(|found| (found, true))),
        }
        .ok_or_else(|| format!("member row {:#x}: is_owner flag not found", row - image.base))?;
        let ((user_id, is_owner), props_first) = found;
        if order.is_some_and(|known| known != props_first) {
            return Err(format!(
                "member row {:#x} takes its props in another argument",
                row - image.base
            ));
        }
        order = Some(props_first);
        rows.push(Row {
            at: row,
            user_id,
            is_owner,
        });
    }
    Ok(Targets {
        rows,
        props_first: order.ok_or("owner crown has no callers")?,
    })
}

fn entry(image: &Image) -> Result<Targets, String> {
    let targets = locate(image)?;
    for &Row { at: row, .. } in &targets.rows {
        let forwarded = if image.arm64 { 8 } else { 6 };
        arguments::forwards(image, row, forwarded)
            .or_else(|_| arguments::forwards(image, row, 5))
            .or_else(|_| arguments::forwards(image, row, 4))
            .map_err(|r| r.describe(&format!("member row {:#x}", row - image.base)))?;
    }
    Ok(targets)
}

unsafe fn enter(props: *const u8, slot: usize) {
    if props.is_null() {
        return;
    }
    // SAFETY: the guild option at +0 and +8, the user id and the flag offsets were read out of the row builders.
    let (guild, user, owner) = unsafe {
        let [some, guild] = props.cast::<[u64; 2]>().read_unaligned();
        let user = props.add(USER_ID[slot].load(Ordering::Relaxed)).cast::<u64>();
        let owner = props.add(IS_OWNER[slot].load(Ordering::Relaxed)).read();
        (if some == 0 { 0 } else { guild }, user.read_unaligned(), owner != 0)
    };
    member_list_decorators::rows::enter(member_list_decorators::Row::Member { guild, user, owner });
}

unsafe fn force(props: *mut u8, slot: usize) -> *mut u8 {
    if props.is_null() || !settings_model::get_or("plugins.ForceOwnerCrown.enabled", false) {
        return std::ptr::null_mut();
    }
    // SAFETY: the guild option at +0 and +8, the user id and the flag offsets were read out of the row builders.
    unsafe {
        let flag = props.add(IS_OWNER[slot].load(Ordering::Relaxed));
        let guild = props.cast::<u64>().read_unaligned();
        let guild_id = props.add(8).cast::<u64>().read_unaligned();
        let user_id = props
            .add(USER_ID[slot].load(Ordering::Relaxed))
            .cast::<u64>()
            .read_unaligned();
        if guild == 0 || *flag != 0 || !state::is_guild_owner(guild_id, user_id) {
            return std::ptr::null_mut();
        }
        flag.write(1);
        flag
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn detour<const SLOT: usize>(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> usize {
    let props = if PROPS_FIRST.load(Ordering::Relaxed) { a } else { b } as *mut u8;
    // SAFETY: `props` is the row builder's props argument.
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        super::better_activities::decorate(props, SLOT);
        enter(props, SLOT);
    }));
    // SAFETY: as above.
    let forced = catch_unwind(AssertUnwindSafe(|| unsafe { force(props, SLOT) })).unwrap_or(std::ptr::null_mut());
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(TRAMPOLINES[SLOT].load(Ordering::Acquire)) };
    let out = original(a, b, c, d, e, f);
    if !forced.is_null() {
        // SAFETY: `force` set this byte in the caller's props, which outlive the call.
        unsafe { forced.write(0) };
    }
    out
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_force_owner_crown_pre(props: *mut u8, slot: usize) -> *mut u8 {
    // SAFETY: `props` is the row builder's x0.
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        super::better_activities::decorate(props, slot);
        enter(props, slot);
    }));
    // SAFETY: as above.
    catch_unwind(AssertUnwindSafe(|| unsafe { force(props, slot) })).unwrap_or(std::ptr::null_mut())
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_force_owner_crown_post(forced: *mut u8) {
    if !forced.is_null() {
        // SAFETY: `force` set this byte in the caller's props, which outlive the call.
        unsafe { forced.write(0) };
    }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_force_owner_crown_entry_0();
    fn eq_force_owner_crown_entry_1();
    fn eq_force_owner_crown_entry_2();
    fn eq_force_owner_crown_entry_3();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_force_owner_crown_entry_0",
    ".globl _eq_force_owner_crown_entry_1",
    ".globl _eq_force_owner_crown_entry_2",
    ".globl _eq_force_owner_crown_entry_3",
    ".p2align 2",
    "_eq_force_owner_crown_entry_0:",
    "    mov x17, #0",
    "    b 1f",
    "_eq_force_owner_crown_entry_1:",
    "    mov x17, #1",
    "    b 1f",
    "_eq_force_owner_crown_entry_2:",
    "    mov x17, #2",
    "    b 1f",
    "_eq_force_owner_crown_entry_3:",
    "    mov x17, #3",
    "1:",
    "    stp x29, x30, [sp, #-112]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    stp x8, x17, [sp, #80]",
    "    mov x1, x17",
    "    bl _eq_force_owner_crown_pre",
    "    str x0, [sp, #96]",
    "    ldp x8, x17, [sp, #80]",
    "    adrp x16, {tramps}@PAGE",
    "    add x16, x16, {tramps}@PAGEOFF",
    "    ldr x16, [x16, x17, lsl #3]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    blr x16",
    "    stp x0, x1, [sp, #16]",
    "    ldr x0, [sp, #96]",
    "    bl _eq_force_owner_crown_post",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #112",
    "    ret",
    tramps = sym TRAMPOLINES,
);

pub fn install(image: &Image) -> String {
    let targets = match entry(image) {
        Ok(targets) => targets,
        Err(e) => return format!("ForceOwnerCrown: {e}"),
    };
    for (row, (user_id, is_owner)) in targets.rows.iter().zip(USER_ID.iter().zip(&IS_OWNER)) {
        user_id.store(row.user_id, Ordering::Relaxed);
        is_owner.store(row.is_owner, Ordering::Relaxed);
    }
    PROPS_FIRST.store(targets.props_first, Ordering::Relaxed);
    #[cfg(target_arch = "x86_64")]
    let detours = [
        detour::<0> as *const () as usize,
        detour::<1> as *const () as usize,
        detour::<2> as *const () as usize,
        detour::<3> as *const () as usize,
    ];
    #[cfg(target_arch = "aarch64")]
    let detours = [
        eq_force_owner_crown_entry_0 as *const () as usize,
        eq_force_owner_crown_entry_1 as *const () as usize,
        eq_force_owner_crown_entry_2 as *const () as usize,
        eq_force_owner_crown_entry_3 as *const () as usize,
    ];
    let hooks: Vec<(usize, usize, &AtomicUsize)> = targets
        .rows
        .iter()
        .zip(detours)
        .zip(&TRAMPOLINES)
        .map(|((row, detour), slot)| (row.at, detour, slot))
        .collect();
    // SAFETY: each row builder was found through its call to the owner crown and checked with `arguments::forwards`.
    match unsafe { Hook::install_all(&hooks) } {
        Ok(()) => format!(
            "ForceOwnerCrown: hooked {} member rows at {}",
            targets.rows.len(),
            targets
                .rows
                .iter()
                .map(|row| format!("{:#x}", row.at - image.base))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err((at, e)) => format!("ForceOwnerCrown: hook at {:#x} failed: {e}", at - image.base),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_member_rows_and_the_owner_flag() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let mut pins = Pins::open(&image, "force_owner_crown");
            let targets = entry(&image).expect(variable);
            pins.list("rows", targets.rows.iter().map(|row| Address(row.at - image.base)));
            let first = &targets.rows[0];
            pins.pin("user_id_offset", Offset(first.user_id));
            pins.pin("is_owner_offset", Offset(first.is_owner));
            let mut popout = targets.rows.iter().filter(|row| row.user_id != first.user_id);
            if let Some(row) = popout.next() {
                assert!(popout.all(|other| (other.user_id, other.is_owner) == (row.user_id, row.is_owner)));
                pins.pin("popout.user_id_offset", Offset(row.user_id));
                pins.pin("popout.is_owner_offset", Offset(row.is_owner));
            }
        }
    }
}
