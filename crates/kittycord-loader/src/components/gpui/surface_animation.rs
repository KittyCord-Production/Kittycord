use std::collections::BTreeSet;
use std::sync::OnceLock;

use iced_x86::{MemorySize, Mnemonic, OpKind, Register};

use super::{locate, surface_resolver::x64_function};
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::image::Image;

static FRAME_REQUEST: OnceLock<FrameRequest> = OnceLock::new();

pub(super) fn prepare(image: &Image) {
    match FrameRequest::locate(image) {
        Ok(request) => {
            let _ = FRAME_REQUEST.set(request);
        }
        Err(error) => crate::log(&format!("surface classes: {error}")),
    }
}

pub(super) fn available() -> bool {
    FRAME_REQUEST
        .get()
        .is_some_and(|request| request.reduce_motion.is_some())
}

/// The caller supplies the App borrowed by the native style resolver.
pub(super) unsafe fn reduce_motion(app: usize) -> bool {
    if app == 0 {
        return true;
    }
    let Some(offset) = FRAME_REQUEST.get().and_then(|request| request.reduce_motion) else {
        return true;
    };
    // SAFETY: the animation layout proved this byte is the App preference.
    unsafe { (app as *const u8).add(offset).read() != 0 }
}

/// The caller holds the live GPUI Window on its render thread.
pub(super) unsafe fn request_frame(window: usize) -> bool {
    FRAME_REQUEST
        .get()
        .is_some_and(|request| unsafe { request.schedule(window) })
}

/// The GPUI Window is live and borrowed on its render thread.
pub(super) unsafe fn rendered_views(window: usize) -> Option<Box<[u64]>> {
    let request = FRAME_REQUEST.get()?;
    // SAFETY: the animation entry checked that its current view comes from
    // the last 8-byte entity ID in this Window's rendered view stack.
    unsafe { request.rendered_views(window) }
}

struct FrameRequest {
    entry: usize,
    view_count: usize,
    reduce_motion: Option<usize>,
}

impl FrameRequest {
    fn locate(image: &Image) -> Result<Self, &'static str> {
        // AnimationElement's layout references both checked operations in
        // animation.rs. Its no-FPS-cap branch requests a frame for the current view.
        let owners = |column| {
            image
                .functions_at_column("elements/animation.rs".as_bytes(), column)
                .into_iter()
                .collect::<BTreeSet<_>>()
        };
        let first = owners(42);
        let second = owners(47);
        let window = image.functions_at_column("src/window.rs".as_bytes(), 52);
        let uses_view = |entry| window.iter().any(|&(start, _)| start == entry);
        let mut calls = BTreeSet::new();
        let mut preferences = BTreeSet::new();
        for &(start, end) in first.intersection(&second) {
            if image.arm64 {
                preferences.extend(arm64_reduce_motion(image, start));
                calls.extend(
                    image
                        .calls_in(start, end)
                        .into_iter()
                        .map(|(_, to)| to)
                        .filter(|&to| uses_view(to)),
                );
            } else if let Some(code) = x64_function(image, start) {
                preferences.extend(x64_reduce_motion(image, &code));
                calls.extend(
                    code.iter()
                        .filter_map(|ins| locate::call_target(image, ins))
                        .filter(|&to| uses_view(to)),
                );
            }
        }
        let reduce_motion = (preferences.len() == 1).then(|| *preferences.first().unwrap());
        let mut matches = calls.into_iter().filter_map(|entry| {
            let view_count = if image.arm64 {
                arm64_view_count(image, entry)?
            } else {
                x64_view_count(image, entry)?
            };
            Some(Self {
                entry,
                view_count,
                reduce_motion,
            })
        });
        matches
            .next()
            .filter(|_| matches.next().is_none())
            .ok_or("GPUI animation frame request unavailable")
    }

    unsafe fn rendered_views(&self, window: usize) -> Option<Box<[u64]>> {
        if window == 0 {
            return None;
        }
        // SAFETY: the locator verifies the pointer and length of the native Vec.
        let length = unsafe { (window as *const u8).add(self.view_count).cast::<usize>() };
        let len = unsafe { length.read_unaligned() };
        let capacity = unsafe { length.sub(2).read_unaligned() };
        let data = unsafe { length.sub(1).cast::<*const u64>().read_unaligned() };
        if len == 0 || len > capacity || capacity > isize::MAX as usize / size_of::<u64>() || data.is_null() {
            return None;
        }
        // SAFETY: the render call owns the Window and all IDs are initialized.
        Some(
            (0..len)
                .map(|index| unsafe { data.add(index).read_unaligned() })
                .collect(),
        )
    }

    unsafe fn schedule(&self, window: usize) -> bool {
        if window == 0 {
            return false;
        }
        // SAFETY: the caller borrows the live Window. The locator checked
        // the view-stack length field and the frame request's single Window argument.
        unsafe {
            if (window as *const u8)
                .add(self.view_count)
                .cast::<usize>()
                .read_unaligned()
                == 0
            {
                return false;
            }
            let request: unsafe extern "C-unwind" fn(usize) = std::mem::transmute(self.entry);
            request(window);
        }
        true
    }
}

fn x64_view_count(image: &Image, entry: usize) -> Option<usize> {
    let (args, halves) = locate::abi(image);
    let code = x64_function(image, entry)?;
    let tail = code.iter().position(|ins| {
        ins.mnemonic() == Mnemonic::Jmp
            && locate::branch_target(image, ins).is_some_and(|to| image.function_start(to) == Some(to) && to != entry)
    })?;
    let body = &code[..tail];
    let mut fields = body.iter().filter(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == args[0]
            && ins.memory_index() == Register::None
    });
    let depth = fields.next()?;
    let views = fields.next()?;
    if fields.next().is_some() || views.memory_displacement64().checked_add(8)? != depth.memory_displacement64() {
        return None;
    }
    let index = depth.op0_register();
    let base = views.op0_register();
    let reads_half = |register, offset| {
        body.iter().any(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_register() == register
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == base
                && ins.memory_index() == index
                && ins.memory_index_scale() == 8
                && ins.memory_displacement64() as i64 == offset
        })
    };
    (reads_half(halves[1], -8) && reads_half(halves[2], -4)).then_some(depth.memory_displacement64() as usize)
}

fn arm64_view_count(image: &Image, entry: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(entry)?;
    let code = image.read(start, end.checked_sub(start)?)?;
    let instructions: Vec<_> = code
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(index, word)| arm64::decode(u32::from_le_bytes(*word), start + index * 4))
        .collect();
    if start != entry {
        return None;
    }
    let head = instructions.get(..6)?;
    let rest = &instructions[3..];
    let loaded = |register| {
        head.iter().find_map(|ins| match *ins {
            Ins::Load {
                rn: 0,
                rt,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            } if rt == register => Some(offset),
            _ => None,
        })
    };
    let (end_ptr, views, count) = head.iter().find_map(|ins| match *ins {
        Ins::AddReg {
            rd,
            rn,
            rm,
            sub: false,
            flags: false,
            extended: false,
        } => Some((rd, loaded(rn)?, loaded(rm)?)),
        _ => None,
    })?;
    if views + 8 != count {
        return None;
    }
    let tails = rest.windows(2).any(|pair| {
        matches!(pair, [
        Ins::LoadPair { rn, rt: 1, rt2: 2, offset: -8, size: 4, mode: Addressing::Offset, simd: false },
        Ins::B(target),
    ] if *rn == end_ptr && image.function_start(*target) == Some(*target) && *target != entry)
    });
    tails.then_some(count as usize)
}

fn x64_reduce_motion(image: &Image, code: &[iced_x86::Instruction]) -> Option<usize> {
    let (args, _) = locate::abi(image);
    // The closure's second input captures the App in its first pointer.
    let (at, app) = code.iter().take(32).enumerate().find_map(|(at, ins)| {
        (ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_size() == MemorySize::UInt64
            && ins.memory_base() == args[1]
            && ins.memory_index() == Register::None
            && ins.memory_displacement64() == 0)
            .then_some((at, ins.op0_register()))
    })?;
    let mut checks = code[at + 1..].iter().take(50).enumerate().filter_map(|(index, ins)| {
        (ins.mnemonic() == Mnemonic::Cmp
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_size() == MemorySize::UInt8
            && ins.memory_base() == app
            && ins.memory_index() == Register::None
            && ins.op1_kind() == OpKind::Immediate8
            && ins.immediate8() == 0
            && code[at + 2 + index..]
                .iter()
                .find(|next| next.mnemonic() != Mnemonic::Mov)
                .is_some_and(|next| next.mnemonic() == Mnemonic::Je))
        .then_some(ins.memory_displacement64() as usize)
    });
    checks.next().filter(|_| checks.next().is_none())
}

fn arm64_reduce_motion(image: &Image, entry: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(entry)?;
    let instructions = |from, len| -> Option<Vec<Ins>> {
        Some(
            image
                .read(from, len)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(index, word)| arm64::decode(u32::from_le_bytes(*word), from + index * 4))
                .collect(),
        )
    };
    let code = instructions(start, (end - start).min(240))?;
    let app = code.iter().find_map(|ins| match *ins {
        Ins::Load {
            rt,
            rn: 0,
            offset: 0,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        } => Some(rt),
        _ => None,
    })?;
    let mut checks = code.iter().enumerate().filter_map(|(at, &ins)| {
        if let Ins::Load {
            rt,
            rn,
            offset,
            size: 1,
            mode: Addressing::Offset,
            simd: false,
        } = ins
            && rn == app
            && code[at + 1..]
                .iter()
                .find(|next| !matches!(next, Ins::Store { .. } | Ins::StorePair { .. }))
                .is_some_and(
                    |next| matches!(*next, Ins::Tbz { rt: tested, bit: 0, nonzero: false, .. } if tested == rt),
                )
        {
            return usize::try_from(offset).ok();
        }
        let [
            Ins::MovReg { rd: 0, rm },
            Ins::Bl(query),
            Ins::Tbz {
                rt: 0,
                bit: 0,
                nonzero: false,
                ..
            },
        ] = *code.get(at..at + 3)?
        else {
            return None;
        };
        if rm != app || image.function_start(query) != Some(query) {
            return None;
        }
        let code = instructions(query, 8)?;
        let [
            Ins::Load {
                rt: 0,
                rn: 0,
                offset,
                size: 1,
                mode: Addressing::Offset,
                simd: false,
            },
            Ins::Ret,
        ] = *code
        else {
            return None;
        };
        usize::try_from(offset).ok()
    });
    checks.next().filter(|_| checks.next().is_none())
}

#[test]
fn surface_animation_locates_the_native_frame_request_on_canary() {
    for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let request = FrameRequest::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let basics = locate::basics(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let (_, _, views, _) =
            super::prepare_dismiss(&image, basics.into_any).unwrap_or_else(|error| panic!("{variable}: {error}"));
        assert_eq!(request.view_count, views[1], "{variable}");
        let views = [5u64, 10, 12];
        let count = request.view_count / size_of::<usize>();
        let mut window = vec![0usize; count + 1];
        window[count - 2] = views.len();
        window[count - 1] = views.as_ptr() as usize;
        window[count] = views.len();
        assert_eq!(
            unsafe { request.rendered_views(window.as_ptr() as usize) }.as_deref(),
            Some(&views[..])
        );
        window[count] += 1;
        assert!(unsafe { request.rendered_views(window.as_ptr() as usize) }.is_none());
        assert!(
            request.reduce_motion.is_some(),
            "{variable}: GPUI reduced-motion preference unavailable"
        );
    }
}
