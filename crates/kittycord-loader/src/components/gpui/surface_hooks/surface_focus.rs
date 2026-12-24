use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::locate::{body, target};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

static SET_FOCUS_HANDLE: AtomicUsize = AtomicUsize::new(0);
static DRAW: AtomicUsize = AtomicUsize::new(0);
static SITES: OnceLock<FocusSites> = OnceLock::new();

#[derive(Debug)]
pub(super) struct FocusSites {
    registration: usize,
    draw: usize,
    rendered_focus: usize,
    rendered_active: usize,
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    let sites = locate(image).ok_or("GPUI focus registration or rendered frame was ambiguous")?;
    let registration = sites.registration;
    let draw = sites.draw;
    SITES.set(sites).map_err(|_| "focus sites already initialized")?;
    // SAFETY: installed during loader initialization. The native registration
    // takes Window, FocusHandle and App. Window::draw takes Window and App
    // and returns the arena-clear token in one register on this host.
    unsafe {
        Hook::install_all(&[
            (registration, set_focus_handle as *const () as usize, &SET_FOCUS_HANDLE),
            (draw, draw_window as *const () as usize, &DRAW),
        ])
    }
    .map_err(|(_, error)| error)
}

unsafe extern "C-unwind" fn set_focus_handle(window: usize, handle: *const [u32; 2], app: usize) {
    // SAFETY: the hook verified the FocusHandle begins with its two-word key.
    if super::surface_refs::collecting_focus(window) {
        super::surface_refs::register_focus(unsafe { handle.read_unaligned() });
    }
    // SAFETY: Hook::install publishes the original before redirecting callers.
    let original: unsafe extern "C-unwind" fn(usize, *const [u32; 2], usize) =
        unsafe { std::mem::transmute(SET_FOCUS_HANDLE.load(Ordering::Acquire)) };
    unsafe { original(window, handle, app) };
}

unsafe extern "C-unwind" fn draw_window(window: usize, app: usize) -> usize {
    // SAFETY: Hook::install publishes the original before redirecting callers.
    let original: unsafe extern "C-unwind" fn(usize, usize) -> usize =
        unsafe { std::mem::transmute(DRAW.load(Ordering::Acquire)) };
    let collects_focus = super::surface_refs::begin_focus(window);
    let collects_targets = super::surface_targets::cache_available() && super::surface_refs::begin_target_frame(window);
    // SAFETY: Native sidebar setters run inside this Window and App draw borrow.
    let sidebar_frame = unsafe { super::sidebar_width_probe::begin_frame(window, app) };
    // SAFETY: this hook has the native GPUI Window rather than its platform handle.
    let token = unsafe {
        super::super::surface_scene::with_native_draw(window, || {
            super::super::surface_native_hits::transform::with_draw(window, || {
                super::super::render_with_app(app as *mut _, || original(window, app))
            })
        })
    };
    crate::components::theme_engine::window_drawn();
    // Anchor a new header transition to the frame that shows its starting layout.
    super::header_cache::frame_drawn(window);
    drop(sidebar_frame);
    if collects_focus {
        // SAFETY: this GPUI Window is live until the draw callback returns.
        super::surface_refs::finish_focus(unsafe { rendered_focus(window) });
    }
    if collects_targets {
        // SAFETY: Window still owns the frame GPUI just rendered.
        unsafe { super::surface_refs::finish_target_frame(window) };
    }
    token
}

unsafe fn rendered_focus(window: usize) -> Option<[u32; 2]> {
    let sites = SITES.get()?;
    // SAFETY: the caller holds the current GPUI Window across the platform draw,
    // and locate checks both fields before and after GPUI swaps frames.
    unsafe {
        if (window as *const u8).add(sites.rendered_active).read() != 1 {
            return None;
        }
        let key = (window as *const u8)
            .add(sites.rendered_focus)
            .cast::<[u32; 2]>()
            .read_unaligned();
        (key[0] != 0).then_some(key)
    }
}

pub(in crate::components::gpui) fn available() -> bool {
    DRAW.load(Ordering::Acquire) != 0
}

pub(super) fn locate(image: &Image) -> Option<FocusSites> {
    let functions = |text: &str| -> BTreeSet<_> {
        image
            .find(text.as_bytes())
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|reference| image.function_start(reference))
            .collect()
    };
    // This diagnostic is emitted from GPUI prepaint after it registers the
    // tracked handle. Several Div monomorphizations share the same call.
    let mut registrations = Vec::new();
    for prepaint in functions("it has no element id") {
        let code = body(image, prepaint)?;
        registrations.extend(code.iter().take(55).enumerate().filter_map(|(i, ins)| {
            let callee = target(ins)?;
            let args = code.get(i.checked_sub(5)?..i)?;
            let uses_handle = args.iter().any(|arg| {
                arg.mnemonic() == Mnemonic::Lea
                    && arg.op0_register() == Register::RDX
                    && matches!(
                        arg.memory_base(),
                        Register::R14 | Register::R15 | Register::RSI | Register::RDI | Register::RBX
                    )
            });
            let native = body(image, callee)?;
            let loads = native
                .windows(2)
                .take(10)
                .any(|pair| load(&pair[0], 4, Register::RDX) == Some(0) && load(&pair[1], 4, Register::RDX) == Some(4));
            (uses_handle && loads).then_some(callee)
        }));
    }
    registrations.sort_unstable();
    let mut common = registrations.chunk_by(|a, b| a == b).filter(|same| same.len() >= 3);
    let registration = *common.next()?.first()?;
    if common.next().is_some() {
        return None;
    }

    // Window::draw resolves the same rendered Frame focus path on each side
    // of the frame swap. Both calls are guarded by the Option<FocusId> tag.
    let mut frames = functions("ElementArenaScope::exit called with a different arena than was entered")
        .into_iter()
        .filter_map(|draw| Some((draw, rendered_frame(&body(image, draw)?)?)));
    let (draw, (rendered_focus, rendered_active)) = frames.next()?;
    frames.next().is_none().then_some(FocusSites {
        registration,
        draw,
        rendered_focus,
        rendered_active,
    })
}

fn load(ins: &Instruction, width: usize, base: Register) -> Option<usize> {
    (matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx)
        && ins.op1_kind() == OpKind::Memory
        && ins.memory_base() == base
        && ins.memory_index() == Register::None
        && ins.memory_size().size() == width)
        .then(|| ins.memory_displacement64() as usize)
}

fn rendered_frame(code: &[Instruction]) -> Option<(usize, usize)> {
    let calls: Vec<_> = code
        .windows(4)
        .enumerate()
        .filter_map(|(index, ops)| {
            let [generation, test, absent, next] = ops else {
                return None;
            };
            let window = generation.memory_base();
            let mut focus = load(generation, 4, window)?;
            let mut after = &code[index + 4..];
            let index_key = if focus == 0 {
                let reload = code.get(index.checked_sub(1)?)?;
                let slot = load(reload, 8, Register::RBP)?;
                if reload.op0_register() != window || next.op0_register() != window {
                    return None;
                }
                let base = load(next, 8, Register::RBP)?;
                let saved = code[..index].windows(3).rev().find(|ops| {
                    ops[2].op0_kind() == OpKind::Memory
                        && ops[2].memory_base() == Register::RBP
                        && ops[2].memory_displacement64() as usize == slot
                })?;
                let [owner, address, store] = saved else { return None };
                if load(owner, 8, Register::RBP) != Some(base)
                    || address.mnemonic() != Mnemonic::Lea
                    || address.memory_base() != owner.op0_register()
                    || address.memory_index() != Register::None
                    || store.mnemonic() != Mnemonic::Mov
                    || address.op0_register() != store.op1_register()
                {
                    return None;
                }
                focus = address.memory_displacement64() as usize;
                let (key, tail) = after.split_first()?;
                after = tail;
                key
            } else {
                next
            };
            if generation.op0_register() != Register::R8D
                || test.mnemonic() != Mnemonic::Test
                || test.op0_register() != Register::R8D
                || test.op1_register() != Register::R8D
                || absent.mnemonic() != Mnemonic::Je
                || index_key.op0_register() != Register::R9D
                || load(index_key, 4, window) != Some(focus + 4)
            {
                return None;
            }
            let call = after.iter().take(9).position(|ins| target(ins).is_some())?;
            let target = target(&after[call])?;
            let active = after[call + 1..]
                .iter()
                .take(26)
                .filter_map(|ins| {
                    let base = ins.memory_base();
                    if matches!(base, Register::RSP | Register::RBP | Register::RIP | Register::None) {
                        return None;
                    }
                    load(ins, 1, base)
                })
                .collect::<BTreeSet<_>>();
            Some((focus, target, active))
        })
        .collect();
    let mut pairs = calls.iter().enumerate().flat_map(|(index, (focus, target, first))| {
        calls[index + 1..].iter().filter_map(move |(other, callee, second)| {
            if focus != other || target != callee {
                return None;
            }
            let mut shared = first.intersection(second);
            let active = *shared.next()?;
            shared.next().is_none().then_some((*focus, active))
        })
    });
    let pair = pairs.next()?;
    pairs.next().is_none().then_some(pair)
}
