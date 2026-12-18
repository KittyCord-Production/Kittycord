use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{OUTSIDE_CALLS, external_callees_of, functions_referencing, read_u32, x86_code, x86_entry};
use crate::api::settings_model;
use crate::utils::arguments::{self, Abi};
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Slots};

static NO_MOSAIC_TRAMP: AtomicUsize = AtomicUsize::new(0);
static NO_MOSAIC_ALLOC: AtomicUsize = AtomicUsize::new(0);
static NO_MOSAIC_DEALLOC: AtomicUsize = AtomicUsize::new(0);

const ALIGN: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct NoMosaicTargets {
    pub layout_mosaic: usize,
    pub host_alloc: usize,
    pub host_dealloc: usize,
}

#[repr(C)]
struct RawVec<T> {
    cap: usize,
    ptr: *mut T,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MosaicCol {
    idx_cap: usize,
    idx_ptr: *mut usize,
    idx_len: usize,
    width: f32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MosaicRow {
    cols_cap: usize,
    cols_ptr: *mut MosaicCol,
    cols_len: usize,
    height: f32,
    flag: u8,
    _pad: [u8; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostCall {
    Alloc,
    Dealloc,
}

fn x86_host_calls(image: &Image, abi: Abi, start: usize, end: usize) -> Vec<(HostCall, usize)> {
    let args = match abi {
        Abi::Win64 => [Register::RCX, Register::RDX, Register::R8],
        Abi::SysV | Abi::Arm64 => [Register::RDI, Register::RSI, Register::RDX],
    };
    let mut known: BTreeMap<Register, u64> = BTreeMap::new();
    let mut pushed = None;
    let mut out = Vec::new();
    for ins in x86_code(image, start, end) {
        let written =
            (ins.op_count() > 0 && ins.op0_kind() == OpKind::Register).then(|| ins.op0_register().full_register());
        match ins.mnemonic() {
            Mnemonic::Push if ins.op0_kind() != OpKind::Register => {
                pushed = Some(ins.immediate(0));
                continue;
            }
            Mnemonic::Pop => {
                if let (Some(reg), Some(value)) = (written, pushed) {
                    known.insert(reg, value);
                }
            }
            Mnemonic::Mov if ins.op1_kind() == OpKind::Register => {
                let value = known.get(&ins.op1_register().full_register()).copied();
                if let Some(reg) = written {
                    match value {
                        Some(value) => known.insert(reg, value),
                        None => known.remove(&reg),
                    };
                }
            }
            Mnemonic::Mov
                if matches!(
                    ins.op1_kind(),
                    OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64
                ) =>
            {
                if let Some(reg) = written {
                    known.insert(reg, ins.immediate(1));
                }
            }
            Mnemonic::Call => {
                let target = image.branch_target(&ins, Slots::InImage);
                let value = |reg: Register| known.get(&reg).copied();
                if let Some(target) = target {
                    if value(args[0]) == Some(ALIGN as u64) && value(args[1]).is_some() {
                        out.push((HostCall::Alloc, target));
                    } else if value(args[2]) == Some(ALIGN as u64) && value(args[1]).is_some() {
                        out.push((HostCall::Dealloc, target));
                    }
                }
                known.clear();
            }
            _ => {
                if let Some(reg) = written {
                    known.remove(&reg);
                }
            }
        }
        pushed = None;
    }
    out
}

fn arm64_host_call(image: &Image, thunk: usize) -> Option<(HostCall, usize)> {
    let mut known = BTreeMap::new();
    let mut pc = thunk;
    for _ in 0..6 {
        match arm64::decode(read_u32(image, pc)?, pc) {
            Ins::B(target) => {
                let value = |reg: u8| known.get(&reg).copied();
                if value(0) == Some(ALIGN) && value(1).is_some() {
                    return Some((HostCall::Alloc, target));
                }
                if value(2) == Some(ALIGN) && value(1).is_some() {
                    return Some((HostCall::Dealloc, target));
                }
                pc = target;
                continue;
            }
            Ins::Load { rt, rn, .. } if rt == rn => {}
            Ins::Mov { rd, imm } if imm <= u16::MAX as u64 => {
                known.insert(rd, imm as usize);
            }
            Ins::Nop => {}
            _ => return None,
        }
        pc += 4;
    }
    None
}

pub fn locate_no_mosaic(image: &Image) -> Result<NoMosaicTargets, String> {
    let notices = functions_referencing(image, b"clip-message-notice");
    if notices.is_empty() {
        return Err("clip-message-notice not found".to_owned());
    }
    let callees = |func: usize| image.callees(func, OUTSIDE_CALLS);
    let switches_on_four = |func: usize| -> bool {
        let Some((start, end)) = image.function_bounds(func) else {
            return false;
        };
        if image.arm64 {
            let words: Vec<Ins> = (start..end)
                .step_by(4)
                .filter_map(|pc| Some(arm64::decode(read_u32(image, pc)?, pc)))
                .collect();
            return words.windows(10).any(|w| {
                matches!(
                    w[0],
                    Ins::Add {
                        rd: 31,
                        imm: -4,
                        flags: true,
                        ..
                    }
                ) && w[1..].iter().any(|ins| matches!(ins, Ins::Br(_)))
            });
        }
        let body = x86_code(image, start, end);
        body.windows(8).any(|w| {
            w[0].mnemonic() == Mnemonic::Cmp
                && w[0].op0_kind() == OpKind::Register
                && w[0].op1_kind() == OpKind::Immediate8to64
                && w[0].immediate(1) == 4
                && w[1].mnemonic() == Mnemonic::Ja
                && w[2..]
                    .iter()
                    .any(|ins| ins.mnemonic() == Mnemonic::Jmp && ins.op0_kind() == OpKind::Register)
        })
    };
    let mut seen = BTreeSet::new();
    let mut frontier: Vec<usize> = notices.into_iter().collect();
    let mut layouts = BTreeSet::new();
    for _ in 0..2 {
        let mut next = Vec::new();
        for func in frontier {
            for callee in callees(func) {
                if seen.insert(callee) {
                    if switches_on_four(callee) {
                        layouts.insert(callee);
                    }
                    next.push(callee);
                }
            }
        }
        frontier = next;
    }
    let layouts: Vec<usize> = layouts.into_iter().collect();
    let [layout_mosaic] = layouts[..] else {
        return Err(format!("layout_mosaic not unique ({} matches)", layouts.len()));
    };

    let (start, end) = image
        .function_bounds(layout_mosaic)
        .ok_or("layout_mosaic has no bounds")?;
    let calls: Vec<(HostCall, usize)> = if image.arm64 {
        external_callees_of(image, layout_mosaic)
            .into_iter()
            .filter_map(|thunk| arm64_host_call(image, thunk))
            .collect()
    } else {
        let abi = arguments::abi(image).map_err(|refusal| refusal.describe("layout_mosaic"))?;
        let mut calls = x86_host_calls(image, abi, start, end);
        // Windows keeps the cleanup that frees the rows in funclets right after the function.
        let mut at = end;
        while let Some((funclet, next)) = image.function_bounds(at).filter(|&(s, _)| s == at).filter(|&(s, _)| {
            x86_code(image, s, s + 5)
                .first()
                .is_some_and(|ins| ins.memory_base() == Register::RSP && ins.op1_register() == Register::RDX)
        }) {
            calls.extend(x86_host_calls(image, abi, funclet, next));
            at = next;
        }
        calls
    };
    let unique = |kind: HostCall| -> Vec<usize> {
        calls
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|&(_, target)| target)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let (allocs, deallocs) = (unique(HostCall::Alloc), unique(HostCall::Dealloc));
    let (&[host_alloc], &[host_dealloc]) = (allocs.as_slice(), deallocs.as_slice()) else {
        return Err(format!(
            "NoMosaic host allocators not unique (alloc={}, dealloc={})",
            allocs.len(),
            deallocs.len()
        ));
    };

    Ok(NoMosaicTargets {
        layout_mosaic: x86_entry(image, layout_mosaic, 4)?,
        host_alloc,
        host_dealloc,
    })
}

fn single_rows(
    out: *mut RawVec<MosaicRow>,
    ratios: *const f32,
    len: usize,
    max_width: f32,
    layout: impl Fn(*mut RawVec<MosaicRow>, *const f32, usize, f32),
) -> bool {
    let alloc_addr = NO_MOSAIC_ALLOC.load(Ordering::Relaxed);
    let dealloc_addr = NO_MOSAIC_DEALLOC.load(Ordering::Relaxed);
    if !settings_model::get_or("plugins.NoMosaic.enabled", false)
        || ratios.is_null()
        || out.is_null()
        || len <= 1
        || len > 128
        || alloc_addr == 0
        || dealloc_addr == 0
    {
        return false;
    }

    // SAFETY: both were read from layout_mosaic's own calls to Phoenix's allocator, (align, size) and (ptr, size, align).
    let host_alloc: extern "C-unwind" fn(usize, usize) -> *mut u8 = unsafe { std::mem::transmute(alloc_addr) };
    // SAFETY: as above.
    let host_dealloc: extern "C-unwind" fn(*mut u8, usize, usize) = unsafe { std::mem::transmute(dealloc_addr) };
    let row_size = core::mem::size_of::<MosaicRow>();
    let out_bytes = len * row_size;
    let out_ptr = host_alloc(ALIGN, out_bytes) as *mut MosaicRow;
    if out_ptr.is_null() {
        return false;
    }

    let mut built = 0usize;
    for i in 0..len {
        let mut tmp = RawVec::<MosaicRow> {
            cap: 0,
            ptr: core::ptr::null_mut(),
            len: 0,
        };
        // Bound each single-item row's width by its aspect ratio * 350px (matching Discord's
        // non-mosaic thumbnail sizing) so portrait/square/landscape images keep distinct widths.
        // SAFETY: `ratios` holds `len` floats.
        let ratio = unsafe { *ratios.add(i) };
        let item_max_width = if ratio.is_finite() && ratio > 0.05 {
            (ratio * 350.0).min(max_width).max(160.0)
        } else {
            max_width
        };
        // SAFETY: as above, one ratio from index `i`.
        layout(&mut tmp, unsafe { ratios.add(i) }, 1, item_max_width);
        if tmp.len == 1 && !tmp.ptr.is_null() {
            // SAFETY: Phoenix returned one initialized row in a buffer of `tmp.cap` rows, `out_ptr` has room for `len`.
            unsafe {
                let row = *tmp.ptr;
                if row.cols_len >= 1 && !row.cols_ptr.is_null() {
                    let col = &*row.cols_ptr;
                    if col.idx_len >= 1 && !col.idx_ptr.is_null() {
                        *col.idx_ptr = i;
                    }
                }
                *out_ptr.add(built) = row;
            }
            built += 1;
        }
        if !tmp.ptr.is_null() && tmp.cap > 0 {
            host_dealloc(tmp.ptr as *mut u8, tmp.cap * row_size, ALIGN);
        }
    }

    if built == 0 {
        host_dealloc(out_ptr as *mut u8, out_bytes, ALIGN);
        return false;
    }

    // SAFETY: `out` is the caller's sret slot for a Vec<MosaicRow>.
    unsafe {
        *out = RawVec {
            cap: len,
            ptr: out_ptr,
            len: built,
        };
    }
    true
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_no_mosaic_entry",
    ".p2align 2",
    "_eq_no_mosaic_entry:",
    "    mov x2, x8",
    "    b _eq_no_mosaic_detour",
    ".globl _eq_call_no_mosaic_tramp",
    ".p2align 2",
    "_eq_call_no_mosaic_tramp:",
    "    mov x16, x0",
    "    mov x8, x1",
    "    mov x0, x2",
    "    mov x1, x3",
    "    br x16",
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_no_mosaic_entry();
    fn eq_call_no_mosaic_tramp(
        tramp: usize,
        sret: *mut RawVec<MosaicRow>,
        ratios: *const f32,
        len: usize,
        max_width: f32,
    );
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_no_mosaic_detour(ratios: *const f32, len: usize, sret: *mut RawVec<MosaicRow>, max_width: f32) {
    let tramp = NO_MOSAIC_TRAMP.load(Ordering::Acquire);
    // SAFETY: the trampoline keeps layout_mosaic's signature, the shim moves the sret pointer into x8.
    let layout = |out, ratios, len, width| unsafe { eq_call_no_mosaic_tramp(tramp, out, ratios, len, width) };
    if !single_rows(sret, ratios, len, max_width, layout) {
        layout(sret, ratios, len, max_width);
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn no_mosaic_detour(
    out: *mut RawVec<MosaicRow>,
    ratios: *const f32,
    len: usize,
    max_width: f32,
) -> *mut RawVec<MosaicRow> {
    // SAFETY: the trampoline is set before the hook is written and keeps layout_mosaic's signature.
    let orig: extern "C-unwind" fn(*mut RawVec<MosaicRow>, *const f32, usize, f32) -> *mut RawVec<MosaicRow> =
        unsafe { std::mem::transmute(NO_MOSAIC_TRAMP.load(Ordering::Acquire)) };
    if single_rows(out, ratios, len, max_width, |out, ratios, len, width| {
        orig(out, ratios, len, width);
    }) {
        return out;
    }
    orig(out, ratios, len, max_width)
}

pub fn install(image: &Image) -> String {
    #[cfg(target_arch = "aarch64")]
    let detour = eq_no_mosaic_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = no_mosaic_detour as *const () as usize;
    match locate_no_mosaic(image) {
        Ok(targets) => {
            NO_MOSAIC_ALLOC.store(targets.host_alloc, Ordering::Relaxed);
            NO_MOSAIC_DEALLOC.store(targets.host_dealloc, Ordering::Relaxed);
            // SAFETY: `layout_mosaic` was matched by its anchors and the detour keeps its signature.
            match unsafe { Hook::install(targets.layout_mosaic, detour, &NO_MOSAIC_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "NoMosaic: hooked layout_mosaic at {:#x}",
                        targets.layout_mosaic - image.base
                    )
                }
                Err(e) => format!("NoMosaic: hook failed: {e}"),
            }
        }
        Err(e) => format!("NoMosaic: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let found = locate_no_mosaic(&image).ok();
            let mut pins = Pins::open(&image, "no_mosaic");
            pins.pin("layout_mosaic", found.map(|t| at(t.layout_mosaic)));
            pins.pin("host_alloc", found.map(|t| at(t.host_alloc)));
            pins.pin("host_dealloc", found.map(|t| at(t.host_dealloc)));
        }
    }
}
