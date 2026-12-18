use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

#[cfg(test)]
use super::super::surface_pointer::Listeners;
use super::super::surface_pointer::{self, MouseEventLayout, MouseInput};
use super::locate::{body, target};
use super::surface_mouse_event;
use crate::plugin_api::surface_classes::{self, PREVENT_DEFAULT, STOP_PROPAGATION, SurfaceEvent};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

type Listener = [usize; 2];
const SLOT: usize = size_of::<usize>();
const VECTOR: usize = 3 * SLOT;
pub(in crate::components::gpui) static POINTER: OnceLock<PointerSites> = OnceLock::new();
static MOUSE_DISPATCH: AtomicUsize = AtomicUsize::new(0);
static DOWN: super::super::CallbackVtable = super::super::CallbackVtable::new(mouse_down as *const c_void);
static MOVE: super::super::CallbackVtable = super::super::CallbackVtable::new(mouse_move as *const c_void);
static EXIT: super::super::CallbackVtable = super::super::CallbackVtable::new(mouse_exit as *const c_void);

thread_local! {
    static DRAG_RELEASE: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(crate) fn release_user_area_drag<T>(window: *mut c_void, dispatch: impl FnOnce() -> T) -> T {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DRAG_RELEASE.set(self.0);
        }
    }

    let moved = surface_classes::data("userArea").contains_key("data-vc-collapsible-ui-user-area-dragging");
    let _restore = Restore(DRAG_RELEASE.replace(moved.then_some(window as usize)));
    let result = dispatch();
    crate::bridge::dispatch_input_notification("equicord:collapsible-ui-drag-release");
    result
}

pub(super) fn can_read_window_pointer() -> bool {
    POINTER.get().is_some_and(|sites| sites.event.window_position.is_some())
}

pub(super) fn prepare(image: &Image) -> Result<(), String> {
    let sites = locate(image)?;
    if sites.event.window_position.is_none() {
        crate::log("surface classes: native window pointer position unavailable");
    }
    // SAFETY: the locator verifies the common GPUI Window dispatch entry with
    // the two words of the erased mouse event and the App in argument four.
    let hook = unsafe {
        Hook::install(
            sites.event.control.entry,
            mouse_dispatch as *const () as usize,
            &MOUSE_DISPATCH,
        )?
    };
    POINTER
        .set(sites)
        .map_err(|_| "pointer sites already initialized".to_owned())?;
    std::mem::forget(hook);
    Ok(())
}

unsafe extern "C-unwind" fn mouse_dispatch(window: usize, input: usize, vtable: usize, app: usize) {
    // SAFETY: installation publishes the original before redirecting callers.
    let original: unsafe extern "C-unwind" fn(usize, usize, usize, usize) =
        unsafe { std::mem::transmute(MOUSE_DISPATCH.load(Ordering::Acquire)) };
    if DRAG_RELEASE.get() == Some(window)
        && let Some(sites) = POINTER.get()
    {
        // The platform dispatch reset these flags before entering the typed
        // mouse handler. Let GPUI update its pointer without firing a click.
        unsafe {
            sites
                .event
                .control
                .apply(window, app, PREVENT_DEFAULT | STOP_PROPAGATION)
        };
    }
    let hits = super::SURFACE_STYLE.get().and_then(|sites| sites.pointer_hits.as_ref());
    unsafe { surface_pointer::with_dispatch(window, hits, || original(window, input, vtable, app)) };
    let position = POINTER.get().and_then(|sites| sites.event.window_position);
    let Some((hits, position)) = hits.zip(position).filter(|_| window != 0) else {
        return;
    };
    // Native geometry also covers thin strips whose children have no hitbox.
    let point = unsafe { (window as *const u8).add(position).cast::<[f32; 2]>().read_unaligned() };
    let has_hit = unsafe { hits.hovered_ids(window) }.next().is_some();
    if super::sidebar_width_probe::update_reveal_hover(window, has_hit.then_some(point)) {
        surface_classes::redraw();
    }
    if let Some([left, top, width, height]) = super::sidebar_width_probe::composer_bounds(window) {
        let [x, y] = point;
        let hovered = width > 0.0
            && height > 0.0
            && (left..=left + width).contains(&x)
            && (top..=top + height).contains(&y)
            && has_hit;
        crate::plugin_api::chat_buttons::update_action_hover(hovered, app as *mut c_void);
    }
}

pub(super) unsafe fn attach(interactivity: *mut u8, mount: Option<(u64, &'static str)>) {
    let (capture, mask) = surface_pointer::listener_capture(mount);
    if mask & SurfaceEvent::MOUSE_MASK == 0 {
        return;
    }
    let (Some(sites), Some(controls)) = (POINTER.get(), super::CONTROLS.get()) else {
        return;
    };
    let allocate = controls.builders.allocate;
    // SAFETY: prepaint supplies the unique live native Div for these vectors.
    unsafe {
        if mask & SurfaceEvent::Down.mask() != 0 {
            surface_pointer::append(sites.grow, interactivity, sites.down, capture, &DOWN, allocate);
        }
        if mask & SurfaceEvent::MOTION_MASK != 0 {
            surface_pointer::append(sites.grow, interactivity, sites.movement, capture, &MOVE, allocate);
            surface_pointer::append(sites.grow, interactivity, sites.exit, capture, &EXIT, allocate);
        }
    }
}

unsafe extern "C-unwind" fn mouse_down(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    // SAFETY: GPUI invokes the closure with its live MouseDownEvent and Hitbox.
    unsafe { dispatch(capture, event, phase, hitbox, window, app, MouseInput::Down) };
}

unsafe extern "C-unwind" fn mouse_move(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
) {
    // SAFETY: GPUI invokes the closure with its live MouseMoveEvent and Hitbox.
    unsafe { dispatch(capture, event, phase, hitbox, window, app, MouseInput::Move) };
}

unsafe extern "C-unwind" fn mouse_exit(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    _hitbox: usize,
    window: usize,
    app: usize,
) {
    if let Some(sites) = POINTER.get() {
        unsafe { surface_pointer::mouse_exit(&sites.event, capture, event, phase, window, app) };
    }
}

unsafe fn dispatch(
    capture: *const [usize; 3],
    event: *const u8,
    phase: u8,
    hitbox: usize,
    window: usize,
    app: usize,
    kind: MouseInput,
) {
    let Some(sites) = POINTER.get() else { return };
    let Some(hits) = super::SURFACE_STYLE.get().and_then(|sites| sites.pointer_hits.as_ref()) else {
        return;
    };
    unsafe { surface_pointer::dispatch(&sites.event, hits, capture, event, phase, hitbox, window, app, kind) };
}

#[derive(Debug)]
pub(in crate::components::gpui) struct PointerSites {
    pub(in crate::components::gpui) down: usize,
    pub(in crate::components::gpui) up: usize,
    pub(in crate::components::gpui) movement: usize,
    pub(in crate::components::gpui) exit: usize,
    grow: usize,
    pub(in crate::components::gpui) event: MouseEventLayout,
}

#[cfg(test)]
impl PointerSites {
    pub(super) fn window_position_available(&self) -> bool {
        self.event.window_position.is_some()
    }
}

fn offset(ins: &Instruction, base: Register) -> Option<usize> {
    (ins.memory_base() == base && ins.memory_index() == Register::None).then(|| ins.memory_displacement64() as usize)
}

fn grow_listener(image: &Image, registration: usize) -> Option<usize> {
    let code = body(image, registration)?;
    let window = code
        .iter()
        .take(16)
        .find(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Register
                && ins.op1_register() == Register::RCX
                && ins.op0_register().is_gpr64()
        })?
        .op0_register();
    let mut growers = BTreeSet::new();
    for (index, ops) in code.windows(4).enumerate() {
        let [len, cap, spare, vector] = ops else { continue };
        let count = len.op0_register();
        let Some(head) = offset(cap, window) else { continue };
        if len.mnemonic() != Mnemonic::Mov
            || len.op1_kind() != OpKind::Memory
            || offset(len, window) != head.checked_add(2 * SLOT)
            || cap.mnemonic() != Mnemonic::Cmp
            || cap.op0_register() != count
            || cap.op1_kind() != OpKind::Memory
            || spare.mnemonic() != Mnemonic::Jne
            || vector.mnemonic() != Mnemonic::Lea
            || vector.op0_register() != Register::RCX
            || offset(vector, window) != Some(head)
        {
            continue;
        }
        let Some((call, grow)) = code[index + 4..]
            .iter()
            .take(3)
            .find_map(|ins| target(ins).map(|grow| (ins, grow)))
        else {
            continue;
        };
        let Some(write) = code.iter().position(|ins| ins.ip() == spare.near_branch_target()) else {
            continue;
        };
        let Some([pointer, index_copy, stride, ..]) = code.get(write..write + 9) else {
            continue;
        };
        if call.next_ip() > pointer.ip()
            || pointer.mnemonic() != Mnemonic::Mov
            || pointer.op1_kind() != OpKind::Memory
            || offset(pointer, window) != head.checked_add(SLOT)
            || index_copy.mnemonic() != Mnemonic::Mov
            || index_copy.op1_register() != count
            || stride.mnemonic() != Mnemonic::Shl
            || stride.op0_register() != index_copy.op0_register()
            || stride.immediate8() != size_of::<Listener>().trailing_zeros() as u8
        {
            continue;
        }
        if !code[write + 3..write + 9].iter().any(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == pointer.op0_register()
                && ins.memory_index() == index_copy.op0_register()
                && ins.memory_size().size() == SLOT
        }) {
            continue;
        }
        let Some(grow_code) = body(image, grow) else { continue };
        let args: Vec<_> = grow_code
            .iter()
            .take_while(|ins| ins.mnemonic() != Mnemonic::Call)
            .collect();
        let size = args.iter().any(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && offset(ins, Register::RSP) == Some(4 * SLOT)
                && matches!(ins.op1_kind(), OpKind::Immediate32 | OpKind::Immediate32to64)
                && ins.immediate(1) as usize == size_of::<Listener>()
        });
        let argument = |register, value| {
            args.iter().any(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_register() == register
                    && ins.op1_kind() == OpKind::Immediate32
                    && ins.immediate32() == value
            })
        };
        if size && argument(Register::R8D, 1) && argument(Register::R9D, SLOT as u32) {
            growers.insert(grow);
        }
    }
    let result = growers.pop_first()?;
    growers.is_empty().then_some(result)
}

pub(super) fn locate(image: &Image) -> Result<PointerSites, &'static str> {
    let locations = image.locations_at_column(b"elements/div.rs", 35);
    let paints: BTreeSet<_> = locations
        .iter()
        .flat_map(|&location| image.lea_refs(location))
        .filter_map(|reference| image.function_start(reference))
        .collect();
    let mut paints = paints.into_iter();
    let paint = paints
        .next()
        .filter(|_| paints.next().is_none())
        .ok_or("native Div listener drain is ambiguous")?;
    let code = body(image, paint).ok_or("native Div listener drain has no body")?;
    let drains: Vec<_> = code
        .windows(5)
        .enumerate()
        .filter_map(|(index, instructions)| {
            let [first, second, location, count, call] = instructions else {
                return None;
            };
            // The compiler may fetch the length before materializing the Vec address.
            let (vector, len) = if first.mnemonic() == Mnemonic::Lea {
                (first, second)
            } else {
                (second, first)
            };
            let base = vector.memory_base();
            let offset = offset(vector, base)?;
            (vector.mnemonic() == Mnemonic::Lea
                && !matches!(base, Register::None | Register::RSP | Register::RBP | Register::RIP)
                && len.mnemonic() == Mnemonic::Mov
                && len.op1_kind() == OpKind::Memory
                && self::offset(len, base) == offset.checked_add(2 * SLOT)
                && location.mnemonic() == Mnemonic::Lea
                && location.op0_register() == Register::RDX
                && location.is_ip_rel_memory_operand()
                && count.mnemonic() == Mnemonic::Mov
                && count.op0_register() == Register::RCX
                && count.op1_register() == len.op0_register())
            .then_some((index, base, offset, target(call)?, location.ip_rel_memory_address()))
        })
        .take(6)
        .collect();
    let [
        (down_at, base, down, drain, caller),
        (_, _, up, ..),
        _,
        (move_at, _, movement, ..),
        (exit_at, _, exit, ..),
        (next_at, ..),
    ] = drains.as_slice()
    else {
        return Err("native pointer listener vectors not found");
    };
    if !drains.iter().enumerate().all(|(i, (_, reg, off, callee, location))| {
        reg == base && *off == down + i * VECTOR && callee == drain && location == caller
    }) {
        return Err("native pointer listener vectors disagree");
    }
    // These mouse listeners are transferred to Window vectors with the same
    // element size and alignment. Resolve the native grow routine from those
    // pushes before using it on the Div vectors that supply the closures.
    let grow = |start, end| -> Option<usize> {
        let mut candidates: BTreeSet<_> = code
            .get(start..end)?
            .iter()
            .filter_map(target)
            .filter_map(|callee| grow_listener(image, callee))
            .collect();
        let result = candidates.pop_first()?;
        candidates.is_empty().then_some(result)
    };
    let grow = grow(*down_at, drains[1].0)
        .filter(|&down| grow(*move_at, *exit_at) == Some(down) && grow(*exit_at, *next_at) == Some(down))
        .ok_or("native mouse listener growth path not shared")?;
    Ok(PointerSites {
        down: *down,
        up: *up,
        movement: *movement,
        exit: *exit,
        grow,
        event: surface_mouse_event::locate(image).ok_or("native mouse event layout not found")?,
    })
}

#[test]
fn surface_pointer_append_preserves_native_entries_and_deduplicates_the_same_listener() {
    unsafe extern "C-unwind" fn grow(list: *mut Listeners) {
        // SAFETY: this test starts with an owned one-element allocation.
        unsafe {
            let list = &mut *list;
            let old = Box::from_raw(list.pointer.cast::<[Listener; 1]>());
            list.pointer = Box::into_raw(Box::new([old[0], [0; 2]])).cast();
            list.capacity = 2;
        }
    }

    unsafe extern "C-unwind" fn allocate(_: usize, _: usize) -> *mut [usize; 3] {
        Box::into_raw(Box::new([0; 3]))
    }

    let stock = [123, 456];
    let mut native = Listeners {
        capacity: 1,
        pointer: Box::into_raw(Box::new([stock])).cast(),
        length: 1,
    };
    let sites = PointerSites {
        down: 0,
        up: 0,
        movement: 0,
        exit: 0,
        grow: grow as *const () as usize,
        event: MouseEventLayout::default(),
    };
    let captured = [4, 5, 6];
    // SAFETY: the mock is the same Vec header shape and both allocations and
    // growth use the test allocator. No callback is invoked in this test.
    unsafe {
        for _ in 0..2 {
            surface_pointer::append(
                sites.grow,
                (&mut native as *mut Listeners).cast(),
                sites.down,
                captured,
                &DOWN,
                allocate as *const () as usize,
            );
        }
        assert_eq!(native.length, 2);
        let slots = Box::from_raw(native.pointer.cast::<[Listener; 2]>());
        assert_eq!(slots[0], stock);
        assert_eq!(slots[1][1], &DOWN as *const _ as usize);
        assert_eq!(*Box::from_raw(slots[1][0] as *mut [usize; 3]), captured);
    }
}
