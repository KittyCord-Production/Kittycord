#[cfg(any(
    all(windows, target_arch = "aarch64"),
    all(target_os = "macos", target_arch = "x86_64")
))]
mod badge_directory;
mod intern;
pub(crate) mod locate;
pub(crate) mod menu_label;
pub(crate) mod menu_navigation;
mod modal;
#[cfg(any(all(any(windows, target_os = "linux"), target_arch = "x86_64"), target_os = "macos"))]
mod mouse_layout;
pub mod platform;
mod scroll_offset;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_animation;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_cache_accesses;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) mod surface_css;
#[cfg(any(
    all(test, windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_geometry;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) mod surface_grid;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_hitbox;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) mod surface_hooks;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_hover;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod surface_identity;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) mod surface_layers;
#[cfg(any(
    all(test, windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) mod surface_native;
#[cfg(any(
    all(test, windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_native_focus;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_native_hits;
#[cfg(any(
    all(test, windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    target_os = "macos"
))]
mod surface_native_input;
#[cfg(any(
    all(test, windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_native_mouse;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_offset;
#[cfg(all(windows, target_arch = "x86_64"))]
mod surface_picture;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_pointer;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_refs;
#[cfg(any(test, windows, target_os = "linux", target_os = "macos"))]
mod surface_resolver;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_scene;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) mod surface_style;
#[cfg(any(
    test,
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_style_layout;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_target_frame;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_transform;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
mod surface_transition;
mod widgets;

use core::ffi::c_void;
use core::mem::transmute;
use core::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::components::artwork;
use crate::utils::arguments;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::flow::{self, Holder, Returns, Value};
use crate::utils::image::{Image, Slots, Survivors, choose};
pub use crate::utils::intern::PoolFull;
use crate::utils::leaked_text;
use crate::utils::ops::{self, Compared, Cond, Condition, Flags, Insn, Op, Operand, Target};
use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
#[cfg(test)]
pub use intern::interned_count;
pub use intern::{Places, interned, interned_asset, interned_placeholder};
#[cfg(target_arch = "x86_64")]
pub use locate::abi;
use locate::{BASICS, Basics, Builders, PREPARED, RasterArg, Style};
pub use locate::{
    SectionView, SharedString, Sidebar, anchor, asset_loader, call_target, install, mana_asset_loader, readiness,
    sidebar, unzoomed, zoom,
};
use locate::{decode_arm64, direct_calls, unwrap_arm64_call};
#[cfg(any(windows, target_os = "macos"))]
pub use modal::ViewRefusal;
pub(crate) use modal::workspace_id;
pub use modal::{
    Ask, MODAL_SIZE_LG, MODAL_SIZE_MD, MODAL_SIZE_SM, MODAL_SIZE_XL, close_view_modal, forget_text_inputs,
    open_custom_view_modal, open_plugin_confirm, open_plugin_info, prepare_modals, redraw_view, remember_settings_view,
    remember_workspace, render_app, set_view_modal_meta,
};
#[cfg(test)]
pub use modal::{has_text_input, remember_text_input};
pub(crate) use scroll_offset::ScrollOffset;
#[cfg(windows)]
pub(crate) use widgets::MENU_SURFACE;
pub(crate) use widgets::MenuMark;
pub use widgets::{Choice, LAST_PRESS, slider_value};

#[repr(C, align(8))]
pub struct Div([u8; 0x88]);

#[repr(C, align(8))]
struct Switch([u8; 0x260]);

#[repr(C, align(16))]
struct Button([u8; 0x400]);

#[repr(C, align(16))]
struct Svg([u8; 0x600]);

#[repr(C)]
struct Callback {
    strong: usize,
    weak: usize,
    action: [usize; 3],
}

unsafe extern "C" fn noop_drop(_: *mut c_void) {}

#[repr(C)]
struct CallbackVtable {
    drop: unsafe extern "C" fn(*mut c_void),
    size: usize,
    align: usize,
    call_once: *const c_void,
    call_mut: *const c_void,
    call: *const c_void,
}

// SAFETY: the vtable contains only immutable function pointers and layout data.
unsafe impl Sync for CallbackVtable {}

impl CallbackVtable {
    const fn new(call: *const c_void) -> Self {
        Self {
            drop: noop_drop,
            size: size_of::<[usize; 3]>(),
            align: align_of::<usize>(),
            call_once: call,
            call_mut: call,
            call,
        }
    }
}

static SWITCH_CALLBACK: CallbackVtable = CallbackVtable::new(on_switch as *const c_void);
static BUTTON_CALLBACK: CallbackVtable = CallbackVtable::new(on_button as *const c_void);
static BUTTON_FOR_CALLBACK: CallbackVtable = CallbackVtable::new(on_button_for as *const c_void);
static OWNED_BUTTON_FOR_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    ..BUTTON_FOR_CALLBACK
};
static OWNED_SWITCH_CALLBACK: CallbackVtable = CallbackVtable {
    drop: drop_owned_arg,
    ..SWITCH_CALLBACK
};
/// What a switch calls when it changes: a handler and the text it hands the handler.
pub struct SwitchAction {
    action: [usize; 3],
    vtable: &'static CallbackVtable,
}

impl SwitchAction {
    /// Calls `change` with `id` itself.
    pub fn fixed(id: &'static str, change: fn(&'static str, bool)) -> SwitchAction {
        SwitchAction {
            action: [change as usize, id.as_ptr() as usize, id.len()],
            vtable: &SWITCH_CALLBACK,
        }
    }

    /// Calls `change` with a copy of `arg` that the switch owns and frees with itself.
    pub fn owned(arg: &str, change: fn(&str, bool)) -> SwitchAction {
        let [arg, len] = leaked_text::leak(arg);
        SwitchAction {
            action: [change as usize, arg, len],
            vtable: &OWNED_SWITCH_CALLBACK,
        }
    }

    /// The text the handler gets.
    #[cfg(test)]
    pub fn text(&self) -> &str {
        let [_, text, len] = self.action;
        // SAFETY: the action holds a 'static text or a copy it owns until release.
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(text as *const u8, len)) }
    }

    /// Drops the action the way Phoenix does when it drops the switch.
    #[cfg(test)]
    pub fn release(mut self) {
        // SAFETY: the action was never handed to a switch, so this is its only drop.
        unsafe { (self.vtable.drop)((&raw mut self.action).cast()) }
    }
}

static HEADER_DISMISS_CALLBACK: CallbackVtable = CallbackVtable::new(on_header_dismiss as *const c_void);

unsafe extern "C" fn drop_owned_arg(action: *mut c_void) {
    // SAFETY: the action of an owning callback is its handler and a text `leaked_text::leak` made, and Phoenix drops
    // the action once.
    unsafe {
        let [_, text, len] = action.cast::<[usize; 3]>().read();
        leaked_text::free([text, len]);
    }
}

unsafe extern "C-unwind" fn on_switch(
    action: *const [usize; 3],
    checked: bool,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures a change handler and the text it is called with, which is either 'static or
    // owned by the closure and handed to a handler that takes any lifetime, so it outlives the call.
    unsafe {
        let [change, id, len] = *action;
        let change: fn(&'static str, bool) = transmute(change);
        change(
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(id as *const u8, len)),
            checked,
        );
    }
}

unsafe extern "C-unwind" fn on_button(
    action: *const usize,
    _event: *const c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures one function pointer of this type.
    let click: fn() = unsafe { transmute(*action) };
    click();
}

unsafe extern "C-unwind" fn on_button_for(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    struct ClickAppGuard;
    impl Drop for ClickAppGuard {
        fn drop(&mut self) {
            CLICK_APP.store(0, Ordering::Relaxed);
        }
    }
    CLICK_APP.store(app as usize, Ordering::Relaxed);
    let _guard = ClickAppGuard;
    // SAFETY: our GPUI closure captures a click handler and the text it is called with, which lives as long as the
    // closure. A handler that takes a `&'static str` only gets one from `BUTTON_FOR_CALLBACK`.
    unsafe {
        let [click, arg, len] = *action;
        let click: fn(&str) = transmute(click);
        let arg = std::str::from_utf8_unchecked(std::slice::from_raw_parts(arg as *const u8, len));
        #[cfg(windows)]
        if arg.starts_with("equicord-header-") {
            return with_window(app, _window, || click(arg));
        }
        click(arg);
    }
}

struct Controls {
    builders: Builders,
    switch_label: usize,
    switch_description: usize,
    button_scale: usize,
    button_wide: Option<usize>,
}

static CONTROLS: OnceLock<Controls> = OnceLock::new();
// StyleRefinement::default and the Interactivity hover_style, hitbox behaviour and
// scroll_offset offsets. See docs/re/hover.md and docs/re/select.md.
static HOVER: OnceLock<(usize, usize, usize, Option<usize>, usize)> = OnceLock::new();
// Interactivity group and group_hover_style offsets.
static GROUP: OnceLock<(usize, usize)> = OnceLock::new();
// Deferred's into_any and the Div's Interactivity box offset. See docs/re/select.md.
static OVERLAY: OnceLock<(usize, usize)> = OnceLock::new();
// Interactivity mouse_down_listeners and element_id offsets, the Window rendered view stack
// (ptr, len) offsets and App::notify. See docs/re/select.md.
static MENU_MOVEMENT: OnceLock<usize> = OnceLock::new();
static DISMISS: OnceLock<(usize, usize, [usize; 2], usize)> = OnceLock::new();
// App's clipboard read, ClipboardItem::text and the drops of the item and the text.
static CLIPBOARD: OnceLock<(usize, usize, [usize; 2], [usize; 2])> = OnceLock::new();
// Mana Button icon (Option<IconName> u16) and disabled offsets, Switch disabled offset,
// and every IconName path with its id.
static BUTTON_FIELDS: OnceLock<(usize, usize)> = OnceLock::new();
static SWITCH_DISABLED: OnceLock<usize> = OnceLock::new();
pub(crate) static ICONS: OnceLock<Vec<(String, u16)>> = OnceLock::new();
static ICON_SET: OnceLock<std::collections::HashSet<String>> = OnceLock::new();
static CLICK_APP: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static IMAGE_APP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
static DIV_VTABLE: AtomicUsize = AtomicUsize::new(0);
static IMAGE_SKIP_LOGGED: OnceLock<()> = OnceLock::new();

pub use modal::with_window;

pub fn is_ready() -> bool {
    readiness().is_ok() && controls_ready()
}

pub(super) fn controls_ready() -> bool {
    BASICS.get().is_some() && CONTROLS.get().is_some()
}

/// Returns the live GPUI `&mut App` pointer while inside a `button_for` / `slot_icon_button`
/// click handler on the main thread, or null outside of a click callback.
pub fn click_app() -> *mut c_void {
    CLICK_APP.load(Ordering::Relaxed) as *mut c_void
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub fn allocate(align: usize, size: usize) -> *mut u8 {
    let allocate = CONTROLS
        .get()
        .map_or_else(crate::patches::gateway::allocator, |controls| {
            controls.builders.allocate
        });
    if allocate == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `allocate` is Phoenix's allocator, the one its own Vecs and Boxes are freed with.
    let allocate: extern "C" fn(usize, usize) -> *mut u8 = unsafe { transmute(allocate) };
    allocate(size, align)
}

pub fn render_with_app<R>(app: *mut c_void, render: impl FnOnce() -> R) -> R {
    struct Restore(usize);
    impl Drop for Restore {
        fn drop(&mut self) {
            IMAGE_APP.set(self.0);
        }
    }
    let _restore = Restore(IMAGE_APP.replace(app as usize));
    render()
}

fn real_target(image: &Image, insn: &Insn) -> Option<usize> {
    match insn.op {
        Op::Call(Target::Direct(at)) | Op::Jump(Target::Direct(at)) if image.arm64 => {
            unwrap_arm64_call(image, insn.at, at)
        }
        Op::Call(Target::Direct(at)) | Op::Jump(Target::Direct(at)) => Some(at),
        Op::Call(Target::Slot(slot)) | Op::Jump(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
        _ => None,
    }
}

fn prepare_clipboard(image: &Image) -> Result<(usize, usize, [usize; 2], [usize; 2]), String> {
    let calls = |function: usize| -> Vec<usize> {
        image.function_bounds(function).map_or_else(Vec::new, |(start, end)| {
            direct_calls(image, start, end - start, false).unwrap_or_default()
        })
    };
    let follow = |mut at: usize, count: usize| -> Option<Vec<usize>> {
        let mut found = Vec::new();
        for _ in 0..64 {
            if found.len() == count {
                return Some(found);
            }
            let insn = *ops::code(image, at, at + 16).first()?;
            at = match insn.op {
                Op::Jump(Target::Direct(target)) => target,
                Op::Jump(_) | Op::Return | Op::Trap | Op::Call(Target::Register(_) | Target::Memory(_)) => return None,
                Op::Call(_) => {
                    found.extend(real_target(image, &insn));
                    insn.next()
                }
                _ => insn.next(),
            };
        }
        None
    };
    let glue = |item: usize| -> Option<[usize; 2]> {
        let mut drop = None;
        for insn in ops::code(image, item, item + 0x100).into_iter().take(16) {
            match insn.op {
                Op::Call(_) => match (drop, real_target(image, &insn)) {
                    (None, callee) => drop = callee,
                    (Some(_), Some(_)) => return None,
                    (Some(_), None) => {}
                },
                Op::Jump(_) => return Some([drop?, real_target(image, &insn)?]),
                Op::Return | Op::Trap | Op::Branch(_) => return None,
                _ => {}
            }
        }
        None
    };
    let text_drops = |text: usize| -> Option<[usize; 2]> {
        let (start, end) = image.function_bounds(text)?;
        let mut stores = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Store {
                src,
                pair: None,
                size: 8,
                ..
            } = insn.op
                && state.operand(src) == Value::Constant(u64::MAX)
            {
                stores.push(insn.next());
            }
            ControlFlow::Continue(())
        });
        let [after] = stores[..] else { return None };
        if let Some(pair) = follow(after, 2).and_then(|calls| calls.try_into().ok()) {
            return Some(pair);
        }
        let [drop_glue] = follow(after, 1)?[..] else {
            return None;
        };
        glue(drop_glue)
    };
    let from_paste_error = image
        .find(b"\x14the clipboard holds ")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_bounds(site))
        .flat_map(|(start, end)| ops::code(image, start, end))
        .filter_map(|call| {
            let read = match call.op {
                Op::Call(_) => real_target(image, &call)?,
                _ => return None,
            };
            // The read may be followed by a reload of the Option's tag before the test.
            let mut seen = 0;
            let some = flow::walk(image, call.next(), call.next() + 0x40, |insn, state| {
                match insn.op {
                    Op::Branch(_) => {
                        return ControlFlow::Break(
                            state
                                .test(insn)
                                .filter(|test| {
                                    test.cond == Cond::Equal
                                        && !test.and
                                        && test.size == 8
                                        && test.rhs == Value::Constant(u64::MAX)
                                })
                                .map(|_| insn.next()),
                        );
                    }
                    Op::Jump(_) | Op::Return | Op::Trap => return ControlFlow::Break(None),
                    Op::Call(_) if real_target(image, insn).is_some() => return ControlFlow::Break(None),
                    _ if insn.writes != 0 || insn.flags != Flags::Kept => seen += 1,
                    _ => {}
                }
                if seen > 2 {
                    ControlFlow::Break(None)
                } else {
                    ControlFlow::Continue(())
                }
            })??;
            let [text, item] = follow(some, 2)?[..] else {
                return None;
            };
            Some((read, text, glue(item)?, text_drops(text)?))
        });
    let mut found: Vec<(usize, usize, [usize; 2], [usize; 2])> = image
        .find(b"failed to read the clipboard for paste: ")
        .into_iter()
        // The format template starts with the piece's length byte.
        .flat_map(|at| image.lea_refs(at - 1))
        .filter_map(|site| image.function_start(site))
        .flat_map(|poll| image.pointer_refs(poll))
        // The future's vtable: drop, size and align, then poll.
        .flat_map(|slot| image.lea_refs(slot - 0x18))
        .filter_map(|site| {
            let spawner = calls(image.function_start(site)?);
            let paste = *spawner.get(1)?;
            let (start, end) = image.function_bounds(paste)?;
            // After ClipboardItem::text, no text drops the item and empty text drops the text, then the item.
            let mut branches = ops::code(image, start, end)
                .into_iter()
                .skip_while(|insn| !matches!(insn.op, Op::Call(_)))
                .filter_map(|insn| match (insn.op, insn.condition?) {
                    (
                        Op::Branch(target),
                        Condition::Flags(Cond::Equal) | Condition::Compared(Compared { and: false, .. }, Cond::Equal),
                    ) => Some(target),
                    _ => None,
                });
            let (item, both) = (follow(branches.next()?, 2)?, follow(branches.next()?, 4)?);
            (both[2..] == item[..]).then_some((
                *spawner.first()?,
                *calls(paste).first()?,
                [item[0], item[1]],
                [both[0], both[1]],
            ))
        })
        .chain(from_paste_error)
        .collect();
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [clipboard] => Ok(clipboard),
        _ => Err(format!("clipboard read not unique ({} matches)", found.len())),
    }
}

type HoverOffsets = (usize, usize, usize, Option<usize>, usize, Option<(usize, usize)>, usize);

fn prepare_hover(image: &Image, text_block: usize, div_new: usize) -> Result<HoverOffsets, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("hover style"))?;
    let calls = |function: usize| -> Vec<usize> {
        image.function_bounds(function).map_or_else(Vec::new, |(start, end)| {
            direct_calls(image, start, end - start, false)
                .unwrap_or_default()
                .into_iter()
                .filter(|target| !(start..end).contains(target))
                .collect()
        })
    };
    // The text element starts from StyleRefinement::default and copies that buffer into itself. The Div it
    // opens does the same with its Interactivity.
    let mut defaults: Vec<(usize, usize)> = calls(text_block)
        .into_iter()
        .filter(|&element| element != div_new)
        .filter_map(|element| {
            let default = *calls(element).first()?;
            let (start, end) = image.function_bounds(element)?;
            let (mut buffer, mut sourced) = (None, false);
            flow::walk(image, start, end, |insn, state| {
                let source = flow::argument_registers(abi)[1];
                let copied = sourced && Some(state.value(source)) == buffer;
                sourced = insn.writes & source.bit() != 0;
                match insn.op {
                    Op::Call(_) if buffer.is_none() && real_target(image, insn) == Some(default) => {
                        buffer = Some(state.value(flow::output_register(abi)));
                    }
                    Op::Immediate { dst, value } if copied && dst == flow::argument_registers(abi)[2] => {
                        return ControlFlow::Break((default, value as usize));
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            })
        })
        .collect();
    defaults.sort_unstable();
    defaults.dedup();
    let [(default, size)] = defaults[..] else {
        return Err(format!(
            "StyleRefinement::default not unique ({} matches)",
            defaults.len()
        ));
    };
    // should_insert_hitbox is up to four calls under Interactivity::prepaint.
    let mut reached: Vec<usize> = image
        .functions_at_column(b"div.rs", 59)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    for _ in 0..4 {
        let callees: Vec<usize> = reached.iter().flat_map(|&function| calls(function)).collect();
        reached.extend(callees);
        reached.sort_unstable();
        reached.dedup();
    }
    let offsets: Vec<_> = reached
        .into_iter()
        .filter_map(|function| {
            // Each field of the element it checks, its size and the constant it is compared with, in order.
            let mut events: Vec<(usize, usize, u8, u64)> = Vec::new();
            let mut count = 0;
            flow::walk::<()>(image, function, function + 0x100, |insn, state| {
                count += 1;
                if insn.op == Op::Return {
                    return ControlFlow::Break(());
                }
                let compared = match (insn.flags, insn.condition) {
                    (_, Some(Condition::Compared(compared, _))) => Some(compared),
                    (Flags::Compared(compared) | Flags::Conditional(compared, _), _) => Some(compared),
                    _ => None,
                };
                if let Some(Compared {
                    lhs,
                    rhs: Operand::Imm(constant),
                    and: false,
                    size,
                }) = compared
                    && let Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        size,
                    } = match lhs {
                        Operand::Mem(mem) => state.load(mem, 0, size),
                        lhs => state.operand(lhs),
                    }
                    && offset > 0
                {
                    events.push((count, offset as usize, size, constant as u64));
                }
                ControlFlow::Continue(())
            });
            // It first checks hitbox_behavior != Normal.
            let behaviour = match events.first() {
                Some(&(at, behaviour, 1, 0)) if at <= 4 => behaviour,
                _ => return None,
            };
            // scroll_offset.is_some() comes right before tracked_focus_handle.is_some().
            let scroll = events.windows(2).find_map(|pair| match pair {
                [(_, scroll, 8, 0), (_, _, 1, 2)] => Some(*scroll),
                _ => None,
            });
            // group.is_some() comes right before scroll_offset.is_some().
            let group = events.windows(2).find_map(|pair| match pair {
                [(_, group, 1, 0xff), (_, next, 8, 0)] if Some(*next) == scroll => Some(*group),
                _ => None,
            });
            // hover_style.is_some() comes right before group_hover.is_some().
            let (hover, group_hover) = events.windows(2).find_map(|pair| match pair {
                [(_, hover, 8, 0), (_, group_hover, 1, 0xff)] => Some((*hover, *group_hover)),
                _ => None,
            })?;
            Some((
                hover,
                behaviour,
                scroll,
                group.map(|group| (group, group_hover)),
                function,
            ))
        })
        .collect();
    let [(offset, behaviour, scroll, group, insertion)] = offsets[..] else {
        return Err(format!("should_insert_hitbox not unique ({} matches)", offsets.len()));
    };
    if offset + 8 > size_of::<Svg>() {
        return Err("hover style outside the svg".to_owned());
    }
    Ok((default, offset, behaviour, scroll, size, group, insertion))
}

fn references_deferred_vtable(image: &Image, function: usize, methods: &[usize]) -> bool {
    let Some(code) = image.code() else {
        return false;
    };
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let word = |at: usize| {
        image
            .read(at, 8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(usize::from_le_bytes)
    };
    let check_vtable = |vtable: usize| -> bool {
        if word(vtable + 0x10) != Some(8) {
            return false;
        }
        [0x20, 0x28].into_iter().any(|slot| {
            let Some(mut target) = word(vtable + slot) else {
                return false;
            };
            if !(code.base..code.base + code.size).contains(&target) {
                return false;
            }
            let entry = locate::unframed_entry(image, target);
            target = match ops::code(image, entry, entry + 0x10).first().map(|thunk| thunk.op) {
                Some(Op::Jump(Target::Direct(real))) => real,
                Some(Op::Jump(Target::Slot(slot))) => image.slot(slot, Slots::InCode).unwrap_or(target),
                _ => target,
            };
            if methods.contains(&target) {
                return true;
            }
            image
                .function_bounds(target)
                .and_then(|(s, e)| direct_calls(image, s, e - s, false).ok())
                .is_some_and(|calls| calls.iter().any(|call| methods.contains(call)))
        })
    };
    flow::addresses(image, start, end)
        .into_iter()
        .any(|(_, vtable)| check_vtable(vtable))
}

fn is_deferred_into_any(image: &Image, candidate: usize, methods: &[usize]) -> bool {
    if references_deferred_vtable(image, candidate, methods) {
        return true;
    }
    let Some((start, end)) = image.function_bounds(candidate) else {
        return false;
    };
    let mut callees = direct_calls(image, start, end - start, true).unwrap_or_default();
    // Also follow a single tail call if Deferred::into_any jumps straight to AnyElement::new.
    if callees.is_empty() {
        let tail = ops::code(image, start, end)
            .into_iter()
            .rev()
            .find_map(|insn| match insn.op {
                Op::Jump(Target::Direct(target)) => Some(Some(target)),
                Op::Jump(Target::Slot(slot)) => Some(image.slot(slot, Slots::InCode)),
                Op::Jump(_) => Some(None),
                _ => None,
            });
        if let Some(Some(target)) = tail
            && (target < start || target >= end)
        {
            callees.push(target);
        }
    }
    matches!(callees[..], [callee] if references_deferred_vtable(image, callee, methods))
}

fn prepare_overlay(image: &Image, style_mut: usize) -> Result<(usize, usize), String> {
    let mut methods: Vec<usize> = [45, 39]
        .into_iter()
        .flat_map(|col| image.locations_at_column(b"elements/deferred.rs", col))
        .flat_map(|location| image.lea_refs(location))
        .filter_map(|site| image.function_start(site))
        .collect();
    methods.sort_unstable();
    methods.dedup();
    if methods.is_empty() {
        return Err("Deferred element methods missing".to_owned());
    }
    // Phoenix calls deferred() once (either out of line or inlined into its caller)
    // and boxes the returned Deferred into an AnyElement right after.
    let mut candidates = Vec::new();
    for location in image.locations_at_column(b"elements/deferred.rs", 27) {
        for site in image.lea_refs(location) {
            let after = direct_calls(image, site, 0x80, true)?;
            match after.as_slice() {
                // deferred() was inlined: first call converts the child, second boxes Deferred.
                [_, into_any, ..] => candidates.push(*into_any),
                // deferred() is out of line: its caller boxes the returned Deferred next.
                [_] => {
                    let Some(deferred) = image.function_start(site) else {
                        continue;
                    };
                    for call_site in modal::callers(image, deferred) {
                        let next = if image.arm64 {
                            direct_calls(image, call_site + 4, 0x3c, true)?.into_iter().next()
                        } else {
                            direct_calls(image, call_site, 0x40, true)?.into_iter().nth(1)
                        };
                        if let Some(into_any) = next {
                            candidates.push(into_any);
                        }
                    }
                }
                [] => {}
            }
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    let into_any = choose(candidates, Survivors::One, |candidate| {
        if is_deferred_into_any(image, candidate, &methods) {
            Ok(candidate)
        } else {
            Err(format!("{candidate:#x} does not box Deferred"))
        }
    })
    .named("Deferred into_any")?;
    let (interactivity, _) =
        surface_resolver::div_style_access(image, style_mut).ok_or("Div style accessor changed")?;
    Ok((into_any, interactivity))
}

/// Boxes an owned GPUI AnyElement as a native Deferred element.
///
/// The caller supplies the verified Deferred boxer and transfers the child
/// from the current render arena. GPUI consumes it as part of the new element.
unsafe fn box_deferred(boxer: usize, child: [u64; 4], priority: usize) -> [u64; 4] {
    #[repr(C)]
    struct Deferred {
        child: [u64; 4],
        priority: usize,
    }

    let mut input = Deferred { child, priority };
    let mut output = [0; 4];
    // SAFETY: the locator verified the native Deferred boxer. Both slots
    // live across the call and the boxer takes ownership of input.child.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        {
            let native: extern "C-unwind" fn(*mut [u64; 4], *mut Deferred) = transmute(boxer);
            native(&mut output, &mut input);
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            boxer,
            output.as_mut_ptr().cast(),
            [std::ptr::addr_of_mut!(input) as usize, 0, 0, 0, 0, 0, 0, 0],
        );
    }
    output
}

fn entity_id_halves(code: &[Instruction], args: [Register; 4], args32: [Register; 4]) -> Result<(), String> {
    let at = code.first().map_or(0, |ins| ins.ip());
    let (mut halves, mut held) = ([false; 2], [true; 3]);
    for ins in code.iter().take_while(|ins| ins.mnemonic() != Mnemonic::Call) {
        let writes_only = matches!(
            ins.mnemonic(),
            Mnemonic::Mov | Mnemonic::Lea | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd | Mnemonic::Pop
        );
        let registers = (0..ins.op_count())
            .filter(|&operand| ins.op_kind(operand) == OpKind::Register && (operand > 0 || !writes_only))
            .map(|operand| ins.op_register(operand));
        let addresses = [ins.memory_base(), ins.memory_index()]
            .into_iter()
            .filter(|_| (0..ins.op_count()).any(|operand| ins.op_kind(operand) == OpKind::Memory));
        for register in registers.chain(addresses) {
            let Some(i) = (1..=3).find(|&i| held[i - 1] && register.full_register() == args[i]) else {
                continue;
            };
            match i {
                3 => return Err(format!("{at:#x} reads a fourth argument")),
                _ if register == args32[i] => halves[i - 1] = true,
                _ => return Err(format!("{at:#x} reads a whole id argument")),
            }
        }
        if ins.op0_kind() == OpKind::Register
            && let Some(i) = (1..=3).find(|&i| ins.op0_register().full_register() == args[i])
        {
            held[i - 1] = false;
        }
    }
    if halves != [true; 2] {
        return Err(format!("{at:#x} does not read both id halves before its first call"));
    }
    Ok(())
}

fn windows_arm64_notify_args(image: &Image, function: usize, end: usize) -> bool {
    let mut halves = [None; 2];
    let fourth = flow::argument_registers(arguments::Abi::Arm64)[3];

    flow::walk(image, function, end, |insn, state| {
        if matches!(insn.op, Op::Call(_)) {
            return ControlFlow::Break(matches!(halves, [Some(lo), Some(hi)] if hi == lo + 4));
        }
        if insn.reads & fourth.bit() != 0 && state.value(fourth) == Value::Argument(3) {
            return ControlFlow::Break(false);
        }
        if let Op::Store {
            src,
            pair,
            mem,
            size: 4,
        } = insn.op
            && let Value::Stack(offset) = state.address(mem, 0)
        {
            match state.operand(src) {
                Value::Argument(1) => {
                    halves[0] = Some(offset);
                    if pair.is_some_and(|reg| state.value(reg) == Value::Argument(2)) {
                        halves[1] = Some(offset + 4);
                    }
                }
                Value::Argument(2) => halves[1] = Some(offset),
                _ => {}
            }
        }
        ControlFlow::Continue(())
    })
    .unwrap_or(false)
}

fn prepare_dismiss(image: &Image, into_any: usize) -> Result<(usize, usize, [usize; 2], usize), String> {
    let functions = |what: &str, file: &[u8], col: u32| -> Result<Vec<usize>, String> {
        let file_name = String::from_utf8_lossy(file);
        let locations = image.locations_at_column(file, col);
        if locations.is_empty() {
            return Err(format!("{what}: no {file_name} column {col} location"));
        }
        let mut functions: Vec<usize> = locations
            .into_iter()
            .flat_map(|location| image.lea_refs(location))
            .filter_map(|site| image.function_start(site))
            .collect();
        functions.sort_unstable();
        functions.dedup();
        if functions.is_empty() {
            return Err(format!(
                "{what}: no function references a {file_name} column {col} location"
            ));
        }
        Ok(functions)
    };
    let notify = if image.arm64 {
        // App::notify may inline WindowInvalidator::invalidate_view or call it directly; check both.
        let direct = functions("App::notify", b"src/window.rs", 36)?;
        let mut notify_cands: Vec<usize> = direct.clone();
        for &f in &direct {
            for site in modal::callers(image, f) {
                if let Some(caller) = image.function_start(site) {
                    notify_cands.push(caller);
                }
            }
        }
        notify_cands.sort_unstable();
        notify_cands.dedup();
        let windows = image.read(image.base, 2) == Some(b"MZ");
        choose(notify_cands, Survivors::One, |function| {
            if windows {
                return image
                    .function_bounds(function)
                    .filter(|&(start, end)| windows_arm64_notify_args(image, start, end))
                    .map(|_| function)
                    .ok_or_else(|| format!("{function:#x} does not take (app, w1, w2)"));
            }
            let insns = image
                .function_bounds(function)
                .and_then(|(start, end)| decode_arm64(image, start, end - start).ok())
                .unwrap_or_default();
            let mut has_pair = false;
            let mut reads_x3 = false;
            for &(_, ins) in insns.iter().take_while(|&&(_, ins)| !matches!(ins, Ins::Bl(_))) {
                match ins {
                    Ins::StorePair {
                        rt: 1,
                        rt2: 2,
                        size: 4,
                        simd: false,
                        ..
                    } => has_pair = true,
                    Ins::MovReg { rm: 3, .. }
                    | Ins::Store { rt: 3, .. }
                    | Ins::StorePair { rt: 3, .. }
                    | Ins::StorePair { rt2: 3, .. } => {
                        reads_x3 = true;
                    }
                    _ => {}
                }
            }
            if has_pair && !reads_x3 {
                Ok(function)
            } else {
                Err(format!("{function:#x} does not take (app, w1, w2)"))
            }
        })
    } else {
        let (args, args32) = locate::abi(image);
        // WindowInvalidator::invalidate_view's borrow, inlined into App::notify.
        choose(
            functions("App::notify", b"src/window.rs", 36)?,
            Survivors::One,
            |function| {
                let code: Vec<Instruction> = image
                    .function_bounds(function)
                    .and_then(|(start, end)| image.read(start, end - start))
                    .map(|code| {
                        Decoder::with_ip(64, code, function as u64, DecoderOptions::NONE)
                            .into_iter()
                            .collect()
                    })
                    .unwrap_or_default();
                entity_id_halves(&code, args, args32).map(|()| function)
            },
        )
    }
    .named("App::notify")?;
    // Window::current_view reads the rendered view stack's len, then its ptr.
    let mut views: Vec<[usize; 2]> = functions("Window::current_view", b"src/window.rs", 52)?
        .into_iter()
        .filter_map(|function| {
            let mut loads = Vec::new();
            let (start, end) = image.function_bounds(function)?;
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Return | Op::Jump(_) = insn.op {
                    return ControlFlow::Break(());
                }
                if let Op::Load {
                    mem,
                    pair: None,
                    size: 8,
                    ..
                } = insn.op
                    && let Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        ..
                    } = state.load(mem, 0, 8)
                    && offset >= 0
                {
                    loads.push(offset as usize);
                }
                ControlFlow::Continue(())
            });
            match loads[..] {
                [len, ptr] if ptr + 8 == len => Some([ptr, len]),
                _ => None,
            }
        })
        .collect();
    views.sort_unstable();
    views.dedup();
    let [views] = views[..] else {
        return Err(format!("Window::current_view not unique ({} matches)", views.len()));
    };
    // Interactivity::paint drains mouse_down_listeners first: the Vec's address, then its len.
    let paints = functions("Interactivity::paint", b"elements/div.rs", 35)?;
    let [paint] = paints[..] else {
        return Err(format!("Interactivity::paint not unique ({} functions)", paints.len()));
    };
    let (start, end) = image
        .function_bounds(paint)
        .ok_or("Interactivity::paint bounds missing")?;
    let windows_arm64 = image.arm64 && image.read(image.base, 2) == Some(b"MZ");
    let arm64_drains = windows_arm64 || image.arm64 && image.read(image.base, 4) == Some(b"\x7fELF");
    let mut drains = Vec::new();
    let mut listeners = Vec::new();
    let mut vec = None;
    flow::walk::<()>(image, start, end, |insn, state| {
        if arm64_drains
            && let Some((base, field)) = vec
            && let Op::Call(Target::Direct(target)) = insn.op
            && let Value::Loaded {
                from: Holder::Argument(0),
                offset,
                size: 8,
            } = state.argument(0)
            && let Value::Address(location) = state.argument(1)
            && state.value(base) == Value::Argument(0)
            && offset == field + 16
        {
            drains.push((target, location, base, field as usize));
        }
        if !arm64_drains
            && let Some((base, offset)) = vec
            && let Op::Load {
                mem:
                    ops::Mem {
                        base: Some(len_base),
                        offset: len,
                        mode: Addressing::Offset,
                    },
                size: 8,
                ..
            } = insn.op
            && len_base == base
            && len == offset + 0x10
        {
            listeners.push((base, offset as usize));
        }
        vec = match insn.op {
            Op::Add { src, imm, .. }
                if imm > 0 && src != ops::Reg::SP && !matches!(state.value(src), Value::Stack(_)) =>
            {
                Some((src, imm))
            }
            Op::Move { .. } if arm64_drains => vec,
            _ => None,
        };
        ControlFlow::Continue(())
    });
    let mut listeners = listeners.into_iter();
    let (_base, mouse_down) = if arm64_drains {
        let mut matches = drains.windows(9).filter(|fields| {
            let (target, location, base, down) = fields[0];
            fields
                .iter()
                .enumerate()
                .all(|(i, &field)| field == (target, location, base, down + i * size_of::<Vec<usize>>()))
        });
        let fields = matches
            .next()
            .filter(|_| matches.next().is_none())
            .ok_or("Div mouse listener vectors missing or ambiguous")?;
        if windows_arm64 {
            #[cfg(windows)]
            let _ = MENU_MOVEMENT.set(fields[3].3);
            (fields[1].2, fields[1].3)
        } else {
            (fields[0].2, fields[0].3)
        }
    } else {
        listeners.next().ok_or("mouse_down_listeners missing")?
    };
    #[cfg(windows)]
    if listeners
        .take(3)
        .eq((1..=3).map(|i| (_base, mouse_down + i * size_of::<Vec<usize>>())))
    {
        let _ = MENU_MOVEMENT.set(mouse_down + 2 * size_of::<Vec<usize>>());
    }
    // Drawable<Div>::request_layout first checks the Div's element_id for None.
    let code = image.code().ok_or("code section missing")?;
    let (start, end) = image.function_bounds(into_any).ok_or("Div into_any bounds missing")?;
    let element_id = flow::addresses(image, start, end)
        .into_iter()
        .filter_map(|(_, vtable)| {
            let word = |at: usize| {
                image
                    .read(at, 8)
                    .map(|bytes| usize::from_le_bytes(bytes.try_into().unwrap()))
            };
            let mut layout = word(vtable + 0x20).filter(|_| word(vtable + 0x10) == Some(8))?;
            if !(code.base..code.base + code.size).contains(&layout) {
                return None;
            }
            let entry = locate::unframed_entry(image, layout);
            layout = match ops::code(image, entry, entry + 0x10).first().map(|thunk| thunk.op) {
                Some(Op::Jump(Target::Direct(real))) => real,
                Some(Op::Jump(Target::Slot(slot))) => image.slot(slot, Slots::InCode).unwrap_or(layout),
                _ => layout,
            };
            flow::walk(image, layout, layout + 0x100, |insn, state| {
                let Flags::Compared(Compared {
                    lhs,
                    rhs: Operand::Imm(0xff),
                    and: false,
                    size,
                }) = insn.flags
                else {
                    return ControlFlow::Continue(());
                };
                let lhs = match lhs {
                    Operand::Mem(mem) => state.load(mem, 0, size),
                    lhs => state.operand(lhs),
                };
                match lhs {
                    Value::Loaded { offset, size: 1, .. } if offset > 0 => {
                        ControlFlow::Break((vtable, offset as usize))
                    }
                    _ => ControlFlow::Continue(()),
                }
            })
        })
        .next()
        .ok_or("Div element_id missing")?;
    let (div_vtable, element_id) = element_id;
    DIV_VTABLE.store(div_vtable, Ordering::Release);
    Ok((mouse_down, element_id, views, notify))
}

fn offset_into(address: Value, buffer: Value, builder: usize) -> Option<i64> {
    let place = |value| match value {
        Value::Stack(at) => Some((None, at)),
        Value::Offset { from, offset } => Some((Some(from), offset)),
        Value::Argument(n) => Some((Some(Holder::Argument(n)), 0)),
        Value::Output => Some((Some(Holder::Output), 0)),
        _ => None,
    };
    match (place(address)?, place(buffer)) {
        ((Some(Holder::Returned(Some(callee))), offset), _) if callee == builder => Some(offset),
        ((holder, at), Some((base, from))) if holder == base => Some(at - from),
        _ => None,
    }
}

fn prepare_button_fields(image: &Image, button_new: usize, button_size: usize) -> Result<(usize, usize), String> {
    // Phoenix sets a button's icon with a 2-byte store of the icon id right after Button::new.
    let icons = locate::icon_names(image, "icons/Settings.svg")?.len() as u64;
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("button icon field"))?;
    let mut votes = std::collections::HashMap::<usize, usize>::new();
    for site in image.callers(button_new) {
        let Some(start) = image.function_start(site) else {
            continue;
        };
        let mut buffer = Value::Unknown;
        let field = flow::walk(image, start, site + 0x60, |insn, state| {
            if insn.at <= site {
                if insn.at == site {
                    buffer = state.value(flow::output_register(abi));
                }
                return ControlFlow::Continue(());
            }
            let Op::Store {
                src,
                pair: None,
                mem,
                size: 2,
            } = insn.op
            else {
                return match insn.op {
                    Op::Call(_) => ControlFlow::Break(None),
                    _ => ControlFlow::Continue(()),
                };
            };
            if !matches!(state.operand(src), Value::Constant(id) if id < icons) {
                return ControlFlow::Continue(());
            }
            let field = offset_into(state.address(mem, 0), buffer, button_new);
            match field.and_then(|field| usize::try_from(field).ok()) {
                Some(field) => ControlFlow::Break(Some(field)),
                None => ControlFlow::Continue(()),
            }
        })
        .flatten();
        if let Some(field) = field.filter(|&field| field + 2 <= button_size) {
            *votes.entry(field).or_default() += 1;
        }
    }
    let stores = votes.values().sum::<usize>();
    let (icon, most) = votes
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .ok_or("button icon stores missing")?;
    if most * 2 <= stores {
        return Err(format!("button icon field not unique ({most} of {stores} stores)"));
    }
    if image.arm64 {
        return Ok((icon, prepare_button_disabled_arm64(image, button_new, button_size)?));
    }
    let stack = |ins: &Instruction| matches!(ins.memory_base(), Register::RSP | Register::RBP | Register::RIP);
    // The payment flow's subscribe button is disabled by the flag that also gives it its tooltip.
    let site = anchor(image, b"DESKTOP_DEVTOOLS_PAYMENT_FLOW_ALREADY_SUBSCRIBED")?;
    let start = image.function_start(site).ok_or("payment flow outside a function")?;
    let code = image.read(start, site - start).ok_or("payment flow outside image")?;
    let code: Vec<Instruction> = Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();
    let test = code
        .windows(3)
        .rposition(|pair| {
            pair[0].mnemonic() == Mnemonic::Test
                && pair[0].op0_kind() == OpKind::Register
                && pair[0].op1_kind() == OpKind::Register
                && pair[0].op0_register() == pair[0].op1_register()
                && (pair[1].mnemonic() == Mnemonic::Je
                    || pair[1].mnemonic() == Mnemonic::Mov && pair[2].mnemonic() == Mnemonic::Je)
        })
        .ok_or("subscribed flag test missing")?;
    let flag = code[test].op0_register().full_register();
    // Linux stores the register the flag was copied from.
    let copied = code[..test]
        .iter()
        .rfind(|ins| ins.op0_kind() == OpKind::Register && ins.op0_register().full_register() == flag)
        .filter(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_kind() == OpKind::Register)
        .map(|ins| ins.op1_register().full_register());
    let disabled = code[..test]
        .iter()
        .rfind(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_size() == MemorySize::UInt8
                && ins.op1_kind() == OpKind::Register
                && (ins.op1_register().full_register() == flag || Some(ins.op1_register().full_register()) == copied)
                && !stack(ins)
        })
        .ok_or("button disabled field missing")?
        .memory_displacement64() as usize;
    if disabled >= button_size {
        return Err("button disabled field outside the button".to_owned());
    }
    Ok((icon, disabled))
}

fn prepare_button_disabled_arm64(image: &Image, button_new: usize, button_size: usize) -> Result<usize, String> {
    // The payment flow's subscribe button is disabled by the flag that also gives it its tooltip.
    let site = anchor(image, b"DESKTOP_DEVTOOLS_PAYMENT_FLOW_ALREADY_SUBSCRIBED")?;
    let start = image.function_start(site).ok_or("payment flow outside a function")?;
    let insns = decode_arm64(image, start, site - start)?;
    // Find the last `tbz wFlag, #0, ...` before the tooltip anchor.
    let (test_idx, flag) = insns
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, &(_, ins))| match ins {
            Ins::Tbz {
                rt,
                bit: 0,
                nonzero: false,
                ..
            } => Some((i, rt)),
            _ => None,
        })
        .ok_or("subscribed flag test missing")?;
    let store_idx = insns[..test_idx]
        .iter()
        .rposition(|&(_, ins)| {
            matches!(
                ins,
                Ins::Store {
                    rt,
                    size: 1,
                    mode: Addressing::Offset,
                    simd: false,
                    ..
                } if rt == flag
            )
        })
        .ok_or("button disabled field missing")?;
    let (
        _,
        Ins::Store {
            rn: store_base,
            offset: store_off,
            ..
        },
    ) = insns[store_idx]
    else {
        unreachable!();
    };
    let disabled = if image.read(image.base, 2) == Some(b"MZ") {
        let store = insns[store_idx].0;
        let mut output = Value::Unknown;
        let mut copy = None;
        flow::walk(image, start, store + 4, |insn, state| {
            match insn.op {
                Op::Call(Target::Direct(target)) if target == button_new => {
                    output = state.value(flow::output_register(arguments::Abi::Arm64));
                    copy = None;
                }
                Op::Call(_) if matches!(output, Value::Stack(_)) && state.argument(1) == output => {
                    copy = Some((state.argument(0), state.argument(2)));
                }
                Op::Store { mem, .. } if insn.at == store => {
                    if let Some((Value::Stack(base), Value::Constant(len))) = copy
                        && let Value::Stack(at) = state.address(mem, 0)
                        && base.checked_add_unsigned(len) == Some(at)
                    {
                        return ControlFlow::Break(len as usize);
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        })
        .ok_or("button disabled store does not follow the copied button prefix")?
    } else if store_base == 31 {
        // Button sits on the stack; find the nearest `add xR, sp, #buf` strictly below `store_off` within `button_size`.
        insns[..store_idx]
            .iter()
            .rev()
            .filter_map(|&(_, ins)| match ins {
                Ins::Add {
                    rn: 31,
                    imm,
                    flags: false,
                    ..
                } if imm > 0 && imm < store_off && ((store_off - imm) as usize) < button_size => {
                    Some((store_off - imm) as usize)
                }
                _ => None,
            })
            .min()
            .ok_or("button stack buffer missing")?
    } else {
        store_off as usize
    };
    if disabled >= button_size {
        return Err("button disabled field outside the button".to_owned());
    }
    Ok(disabled)
}

// Switch::new clears the two flags after the checked byte with one word store; disabled is the first.
fn prepare_switch_disabled(image: &Image, switch_new: usize, switch_size: usize) -> Result<usize, String> {
    let callees = ops::code(image, switch_new, switch_new + 0x80)
        .into_iter()
        .filter_map(|insn| match insn.op {
            Op::Call(Target::Direct(target)) => Some(target),
            _ => None,
        });
    std::iter::once(switch_new)
        .chain(callees)
        .find_map(|at| {
            let returns = Returns::ThroughOutput;
            flow::walk_outlined(image, returns, at, at + 0x180, |insn, state| match insn.op {
                Op::Return => ControlFlow::Break(None),
                Op::Store {
                    src: Operand::Imm(0) | Operand::Reg(ops::Reg::ZERO),
                    pair: None,
                    mem,
                    size: 2,
                } => match state.address(mem, 0) {
                    Value::Offset { offset, .. } if offset > 0 && offset as usize + 2 <= switch_size => {
                        ControlFlow::Break(Some(offset as usize))
                    }
                    _ => ControlFlow::Continue(()),
                },
                _ => ControlFlow::Continue(()),
            })
            .flatten()
        })
        .ok_or_else(|| "switch disabled field missing".to_owned())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn prepare_for_gif_picker(image: &Image) -> Result<(), String> {
    install(image)?;
    if !controls_ready() {
        prepare_controls(image)?;
    }
    modal::prepare_picker_inputs(image)?;
    Ok(())
}

pub fn prepare(image: &Image) -> Result<(), String> {
    let result = locate::install(image).and_then(|()| prepare_controls(image));
    if result.is_ok()
        && let Some(controls) = CONTROLS.get()
    {
        artwork::ready(controls.builders.allocate);
        #[cfg(any(
            all(windows, target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64")
        ))]
        if let Err(error) = badge_directory::install(image) {
            crate::log(&format!("badge directory: {error}"));
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        if let Ok(sites) = surface_native_input::Sites::resolve(image) {
            let _ = surface_native_input::INPUT.set(sites);
        }
    }
    let _ = PREPARED.set(result.is_ok());
    result
}

fn prepare_controls(image: &Image) -> Result<(), String> {
    let basics = BASICS.get().ok_or("GPUI builders not located")?;
    let controls = controls(image, basics)?;
    artwork::ready(controls.builders.allocate);
    if let Err(err) = menu_label::install(basics.div_child_text) {
        crate::log(&format!("menu label colors off: {err}"));
    }
    match prepare_hover(image, basics.text_block, basics.div_new) {
        Ok((default, offset, behaviour, scroll, size, group, insertion)) => {
            let _ = HOVER.set((default, offset, behaviour, scroll, size));
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            if let Err(error) = surface_hitbox::install(image, insertion) {
                crate::log(&format!("surface classes: pointer-events unavailable, {error}"));
            }
            match group {
                Some(group) => {
                    let _ = GROUP.set(group);
                }
                None => crate::log("settings: group hover styles unavailable: no group check before scroll_offset"),
            }
        }
        Err(err) => crate::log(&format!("settings: hover styles unavailable: {err}")),
    }
    match prepare_overlay(image, basics.style_mut) {
        Ok(overlay) => {
            let _ = OVERLAY.set(overlay);
        }
        Err(err) => crate::log(&format!("settings: dropdown overlays off: {err}")),
    }
    match prepare_dismiss(image, basics.into_any) {
        Ok(dismiss) => {
            let _ = DISMISS.set(dismiss);
        }
        Err(err) => crate::log(&format!("settings: dropdown outside clicks and scrolling off: {err}")),
    }
    match prepare_clipboard(image) {
        Ok(clipboard) => {
            let _ = CLIPBOARD.set(clipboard);
            if let Err(err) = platform::prepare(image, clipboard.0) {
                crate::log(&format!(
                    "settings: opening links, revealing files and copying unavailable: {err}"
                ));
            }
        }
        Err(err) => crate::log(&format!("settings: clipboard unavailable: {err}")),
    }
    match prepare_button_fields(image, controls.builders.button_new, controls.builders.button_size) {
        Ok(fields) => {
            let _ = BUTTON_FIELDS.set(fields);
        }
        Err(err) => crate::log(&format!("settings: button icons and disabled buttons off: {err}")),
    }
    match prepare_switch_disabled(image, controls.builders.switch_new, controls.builders.switch_size) {
        Ok(disabled) => {
            let _ = SWITCH_DISABLED.set(disabled);
        }
        Err(err) => crate::log(&format!("settings: disabled switches unavailable: {err}")),
    }
    match locate::icon_names(image, "icons/Settings.svg") {
        Ok(icons) => {
            let set: std::collections::HashSet<String> = icons.iter().map(|(name, _)| name.clone()).collect();
            let _ = ICON_SET.set(set);
            let _ = ICONS.set(icons);
        }
        Err(err) => crate::log(&format!("settings: native icon names unavailable: {err}")),
    }
    if let Err(err) = &controls.builders.svg {
        crate::log(&format!("settings: vector artwork off: {err}"));
    }
    if let Err(err) = &controls.builders.raster {
        crate::log(&format!("settings: images off: {err}"));
    }
    CONTROLS
        .set(controls)
        .map_err(|_| "GPUI controls already prepared".to_owned())
}

fn controls(image: &Image, basics: &Basics) -> Result<Controls, String> {
    let builders = locate::builders(
        image,
        basics,
        size_of::<Switch>(),
        size_of::<Button>(),
        size_of::<Svg>(),
    )?;
    let switches = direct_calls(image, anchor(image, b"a11y-image-descriptions")?, 0x300, false)?;
    // On Linux the setter sits one call below a wrapper. A setter can also drop the old value through a helper
    // that gets the field's address.
    let linux_arm64 = image.arm64 && image.read(image.base, 4) == Some(b"\x7fELF");
    let field = |setter: usize| -> Result<usize, String> {
        let (mut function, mut base) = (setter, None);
        for _ in 0..3 {
            let found = flow::walk_with_output(image, function, function + 0x150, |insn, state| {
                let Flags::Compared(Compared {
                    lhs,
                    rhs: Operand::Imm(0xff),
                    and: false,
                    size,
                }) = insn.flags
                else {
                    return match insn.op {
                        Op::Return => ControlFlow::Break(None),
                        _ => ControlFlow::Continue(()),
                    };
                };
                let (lhs, direct) = match lhs {
                    Operand::Mem(mem) => (state.load(mem, 0, size), true),
                    lhs => (state.operand(lhs), false),
                };
                match lhs {
                    Value::Loaded { offset, size: 1, .. } if (offset > 0 && !direct) || base.is_some() => {
                        ControlFlow::Break(Some(base.unwrap_or(0) + offset as usize))
                    }
                    _ => ControlFlow::Continue(()),
                }
            })
            .flatten();
            if let Some(found) = found {
                return Ok(found);
            }
            let calls = direct_calls(image, function, 0x80, true)?;
            base = None;
            if linux_arm64 {
                if let [copy, setter, after, last] = calls[..]
                    && copy == after
                    && copy == last
                    && copy != setter
                {
                    function = setter;
                    continue;
                }
                let next = *calls.first().ok_or("GPUI setter field missing")?;
                let end = function + 0x80;
                base = flow::walk_outlined(image, Returns::ThroughOutput, function, end, |insn, state| {
                    if let Op::Call(Target::Direct(target)) = insn.op
                        && target == next
                        && let Value::Offset {
                            from: Holder::Argument(0),
                            offset,
                        } = state.argument(0)
                        && offset > 0
                    {
                        return ControlFlow::Break(offset as usize);
                    }
                    ControlFlow::Continue(())
                });
                function = next;
                continue;
            }
            flow::walk_with_output(image, function, function + 0x80, |insn, state| match insn.op {
                Op::Call(_) => ControlFlow::Break(()),
                Op::Add { src, imm, .. } if imm > 0 && state.value(src) == Value::Argument(0) => {
                    base = Some(imm as usize);
                    ControlFlow::Continue(())
                }
                _ => ControlFlow::Continue(()),
            });
            function = *calls.first().ok_or("GPUI setter field missing")?;
        }
        Err("GPUI setter field missing".to_owned())
    };
    // The label and description setters run once each, between the text conversions and copies they share.
    let between: Vec<usize> = switches
        .iter()
        .skip(1)
        .take_while(|&&call| call != builders.switch_into_div)
        .copied()
        .collect();
    let mut setters = between
        .iter()
        .filter(|&&call| between.iter().filter(|&&other| other == call).count() == 1)
        .filter_map(|&setter| field(setter).ok());
    let (Some(switch_label), Some(switch_description)) = (setters.next(), setters.next()) else {
        return Err("Image descriptions switch setters missing".to_owned());
    };
    if switch_label.max(switch_description) + size_of::<SharedString>() > builders.switch_size {
        return Err("Image descriptions switch layout changed".to_owned());
    }
    let remove = anchor(image, b"forum-reaction-remove")?;
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("button byte store"))?;
    // The flag store can sit in an outlined helper after Button::new.
    let button_byte_store = |site: usize| -> Option<usize> {
        let start = image.function_start(site)?;
        let end = site.checked_add(0x40)?;
        let (mut at, mut buffer) = (start, None);
        flow::walk_outlined(image, Returns::InRegister, start, end, |insn, state| {
            if (start..end).contains(&insn.at) {
                at = insn.at;
            }
            if at < site {
                return ControlFlow::Continue(());
            }
            match insn.op {
                Op::Call(_) if real_target(image, insn) == Some(builders.button_new) => {
                    buffer = Some(state.value(flow::output_register(abi)));
                }
                Op::Store {
                    src,
                    pair: None,
                    mem,
                    size: 1,
                } if state.operand(src) == Value::Constant(1) => {
                    if let Some(field) = buffer
                        .and_then(|buffer| offset_into(state.address(mem, 0), buffer, builders.button_new))
                        .filter(|&field| field > 0 && (field as usize) < builders.button_size)
                    {
                        return ControlFlow::Break(field as usize);
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        })
    };
    let button_scale = button_byte_store(remove).ok_or("forum reaction button size missing")?;
    if button_scale >= builders.button_size {
        return Err("forum reaction button size outside its buffer".to_owned());
    }
    // The add payment, invite auth, and register submit buttons are full width Mana buttons.
    let mut wide: Vec<usize> = [&b"subs-add-payment"[..], b"invite-auth-submit", b"register-submit"]
        .into_iter()
        .flat_map(|id| image.find(id))
        .flat_map(|at| image.lea_refs(at))
        .filter_map(button_byte_store)
        .filter(|&at| at < builders.button_size && at != button_scale)
        .collect();
    wide.sort_unstable();
    wide.dedup();
    let button_wide = match wide[..] {
        [at] => Some(at),
        _ => {
            crate::log(&format!("settings: full width buttons off ({} matches)", wide.len()));
            None
        }
    };
    Ok(Controls {
        builders,
        switch_label,
        switch_description,
        button_scale,
        button_wide,
    })
}

fn percent_length(fraction: f32) -> u64 {
    (u64::from(fraction.to_bits()) << 32) | 2
}

pub struct Gpui;

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) unsafe fn overlay_metrics(window: *const u8, viewport: usize, cursor: usize) -> Option<[f32; 4]> {
    DISMISS.get()?;
    OVERLAY.get()?;
    let scale = zoom();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    // SAFETY: the root render borrows Window and both offsets come from this image.
    let [width, height, x, y] = unsafe {
        let [width, height] = window.add(viewport).cast::<[f32; 2]>().read_unaligned();
        let [x, y] = window.add(cursor).cast::<[f32; 2]>().read_unaligned();
        [width, height, x, y].map(|n| n / scale)
    };
    ((1.0..100_000.0).contains(&width) && (1.0..100_000.0).contains(&height) && x.is_finite() && y.is_finite())
        .then_some([width, height, x, y])
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn overlay_metrics() -> Option<(usize, u64, [f32; 4])> {
    let window = modal::RENDER_WINDOW.load(Ordering::Relaxed);
    if window == 0 || window != Gpui::main_window() {
        return None;
    }
    let offset = surface_hooks::surface_input::POINTER.get()?.event.window_position?;
    // SAFETY: the title render borrows this Window and the mouse dispatcher verified the position field.
    let ([width, height], [x, y]) = unsafe {
        (
            Gpui::layout_viewport(window as *mut c_void)?,
            ((window + offset) as *const [f32; 2]).read_unaligned(),
        )
    };
    let scale = zoom();
    Some((
        window,
        Gpui::rendered_view_id(window as *mut c_void),
        [width, height, x / scale, y / scale],
    ))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use surface_hooks::surface_input::release_user_area_drag;

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn note_surface_focus_input(window: *mut c_void, keyboard: bool) {
    surface_refs::note_focus_input(window as usize, keyboard);
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn tracks_surface_focus_input() -> bool {
    crate::plugin_api::surface_classes::has_focus() || surface_css::needs_focus()
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn request_surface_popup(window: *mut c_void, keyboard: bool) {
    surface_refs::request_panel_popup(window as usize, keyboard);
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn observe_composer_expression(window: *mut c_void) {
    surface_refs::observe_overlay(
        surface_refs::OverlayKind::ComposerExpression,
        None,
        Gpui::rendered_view_id(window),
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn composer_controls_pinned() -> bool {
    surface_refs::composer_controls_pinned()
}

pub(crate) fn redraw_workspace() {
    let app = click_app();
    if app.is_null() {
        let _ = crate::plugin_api::notifications::on_app_soon(Gpui::notify_current_view);
    } else {
        Gpui::notify_current_view(app);
    }
}

pub(crate) fn hide_div(div: *mut u8) {
    let (Some(basics), Some(controls)) = (BASICS.get(), CONTROLS.get()) else {
        return;
    };
    let style_mut: extern "C" fn(*mut u8) -> *mut u8 = unsafe { std::mem::transmute(basics.style_mut) };
    let ptr = style_mut(div);
    if ptr.is_null() {
        return;
    }
    let style = Style {
        ptr,
        layout: &controls.builders.layout,
    };
    style.put(style.layout.display, 3u8);
}

pub(crate) fn with_input_app<R>(app: *mut c_void, run: impl FnOnce() -> R) -> R {
    struct Restore(usize);
    impl Drop for Restore {
        fn drop(&mut self) {
            CLICK_APP.store(self.0, Ordering::Relaxed);
        }
    }
    let _restore = Restore(CLICK_APP.swap(app as usize, Ordering::Relaxed));
    run()
}

unsafe extern "C-unwind" fn on_header_dismiss(
    action: *const [usize; 3],
    event: *const [f32; 2],
    phase: u8,
    hitbox: *const u8,
    _window: *mut c_void,
    app: *mut c_void,
) {
    if phase != 1 {
        return;
    }
    // SAFETY: GPUI provides the pointer event, hitbox, captured close callback and the header's view.
    let ([x, y], [left, top, width, height], close, view) = unsafe {
        (
            *event,
            hitbox.add(8).cast::<[f32; 4]>().read_unaligned(),
            transmute::<usize, fn()>((*action)[0]),
            (*action)[1] as u64,
        )
    };
    if !(left..=left + width).contains(&x) || !(top - 32.0 * zoom()..=top + height).contains(&y) {
        close();
        Gpui::notify_view(app, view);
        Gpui::notify_current_view(app);
    }
}

impl Div {
    // The offset must point to an empty boxed mouse-listener Vec of this Div.
    unsafe fn add_mouse_listener(&mut self, offset: usize, action: [usize; 3], callback: &'static CallbackVtable) {
        let Some(&(_, interactivity_off)) = OVERLAY.get() else {
            return;
        };
        // SAFETY: Phoenix owns the fresh Vec and frees the callback and buffer using its own allocator.
        unsafe {
            let data = allocate(align_of::<usize>(), size_of::<[usize; 3]>()).cast::<[usize; 3]>();
            data.write(action);
            let boxed = allocate(align_of::<usize>(), size_of::<[usize; 2]>()).cast::<[usize; 2]>();
            boxed.write([data as usize, callback as *const CallbackVtable as usize]);
            self.0
                .as_mut_ptr()
                .add(interactivity_off)
                .cast::<*mut u8>()
                .read_unaligned()
                .add(offset)
                .cast::<[usize; 3]>()
                .write_unaligned([1, boxed as usize, 1]);
        }
    }
}

impl Gpui {
    pub fn new(_base: usize) -> Gpui {
        Gpui
    }

    fn callback(&self, target: *mut u8, action: [usize; 3], vtable: &'static CallbackVtable) {
        let controls = &CONTROLS.get().unwrap().builders;
        // SAFETY: Phoenix allocates and later drops this Rc using its own allocator.
        unsafe {
            let allocate: extern "C" fn(usize, usize) -> *mut Callback = transmute(controls.allocate);
            let rc = allocate(size_of::<Callback>(), align_of::<Callback>());
            rc.write(Callback {
                strong: 1,
                weak: 1,
                action,
            });
            target.cast::<*mut Callback>().write_unaligned(rc);
            target
                .add(size_of::<usize>())
                .cast::<*const CallbackVtable>()
                .write_unaligned(vtable);
        }
    }

    pub fn button(&self, parent: Div, label: &'static str, variant: u8, click: fn()) -> Div {
        let id = if cfg!(windows) {
            label.trim()
        } else {
            label.trim_start()
        };
        self.any_button(parent, id, label, variant, [click as usize, 0, 0], &BUTTON_CALLBACK)
    }

    // arg doubles as the element ID, so it must be unique on the page.
    pub fn button_for(&self, parent: Div, arg: &'static str, label: &str, variant: u8, click: fn(&'static str)) -> Div {
        let action = [click as usize, arg.as_ptr() as usize, arg.len()];
        self.any_button(parent, arg, label, variant, action, &BUTTON_FOR_CALLBACK)
    }

    pub(crate) fn click_handler(&self, field: *mut u8, arg: &'static str, click: fn(&'static str)) {
        let action = [click as usize, arg.as_ptr() as usize, arg.len()];
        self.callback(field, action, &BUTTON_FOR_CALLBACK);
    }

    pub(crate) fn header_bar_button(
        &self,
        parent: Div,
        id: &'static str,
        button: crate::plugin_api::header_bar::registry::HeaderBarButton,
        title_bar: bool,
    ) -> Div {
        let box_size = if title_bar { 20.0 } else { 24.0 };
        let icon_size = button.icon_size.unwrap_or(16.0).clamp(1.0, box_size);
        let color = if button.selected {
            [0.0, 0.0, 0.83, 1.0]
        } else {
            [0.646, 0.04, 0.604, 1.0]
        };
        let hover = [0.0, 0.0, 0.83, 1.0];
        let mut cell = if button.disabled {
            self.hover_icon(button.icon, icon_size, color, color)
        } else {
            self.slot_icon_button(
                id,
                button.tooltip.unwrap_or(button.label),
                button.icon,
                box_size,
                icon_size,
                0.0,
                color,
                hover,
                None,
                crate::plugin_api::header_bar::registry::click,
            )
        };
        if !button.disabled && button.on_right_click.is_some() {
            cell = self.attach_right_click(cell, id, |id, app| {
                with_input_app(app, || crate::plugin_api::header_bar::registry::right_click(id));
            });
        }
        if title_bar {
            cell = self.block_mouse(cell);
        }
        if let Some(render) = button.popout {
            let mut layer = self.style(unzoomed(|| render(self)), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<1>(style.layout.inset, 23.0);
                style.px::<1>(style.layout.inset + 8, 0.0);
            });
            if let (Some(close), Some(&(down, ..))) = (button.on_dismiss, DISMISS.get()) {
                // SAFETY: the new layer has an empty native mouse-down listener list.
                let view = Self::active_render_view_id() as usize;
                unsafe { layer.add_mouse_listener(down, [close as usize, view, 0], &HEADER_DISMISS_CALLBACK) };
            }
            cell = self.deferred_overlay(cell, layer, None);
        }
        self.child(parent, cell)
    }

    pub fn can_paste(&self) -> bool {
        CLIPBOARD.get().is_some()
    }

    // Only inside a button_for click, which provides the app.
    pub fn clipboard_text(&self) -> Option<String> {
        // SAFETY: a set CLICK_APP is the live App of the click running on this thread.
        unsafe { Self::app_clipboard_text(CLICK_APP.load(Ordering::Relaxed)) }
    }

    /// # Safety
    /// On the main thread, with the live App that an app task or a click handler gets, or 0.
    pub unsafe fn app_clipboard_text(app: usize) -> Option<String> {
        let &(read, text, item_drops, text_drops) = CLIPBOARD.get()?;
        if app == 0 {
            return None;
        }
        let (mut item, mut string) = ([0usize; 3], [0usize; 3]);
        // SAFETY: the calls Phoenix's text input pastes with. Both write an Option whose
        // None is a first word of usize::MAX. Phoenix's own drops free the item and text,
        // since only Phoenix's allocator can.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let read: extern "C" fn(*mut [usize; 3], usize) = transmute(read);
                read(&mut item, app);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(read, item.as_mut_ptr().cast(), [app, 0, 0, 0, 0, 0, 0, 0]);
            if item[0] == usize::MAX {
                return None;
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let text: extern "C" fn(*mut [usize; 3], *const [usize; 3]) = transmute(text);
                text(&mut string, &item);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                text,
                string.as_mut_ptr().cast(),
                [item.as_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
            let pasted = (string[0] != usize::MAX).then(|| {
                let pasted =
                    String::from_utf8_lossy(std::slice::from_raw_parts(string[1] as *const u8, string[2])).into_owned();
                for drop in text_drops {
                    transmute::<usize, extern "C" fn(*mut [usize; 3])>(drop)(&mut string);
                }
                pasted
            });
            for drop in item_drops {
                transmute::<usize, extern "C" fn(*mut [usize; 3])>(drop)(&mut item);
            }
            pasted
        }
    }

    // A Mana button with a leading icon (an IconName path such as "icons/Trash.svg").
    // A disabled button never calls click. size is Mana's Xs 0, Sm 1 or Md 2, wide fills the parent.
    #[allow(clippy::too_many_arguments)]
    pub fn button_with(
        &self,
        parent: Div,
        label: &'static str,
        variant: u8,
        size: u8,
        wide: bool,
        icon: Option<&'static str>,
        disabled: bool,
        click: fn(),
    ) -> Div {
        let action = [click as usize, 0, 0];
        self.any_button_with(
            parent,
            label,
            label,
            variant,
            size,
            wide,
            icon,
            disabled,
            false,
            action,
            &BUTTON_CALLBACK,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button_for_icon(
        &self,
        parent: Div,
        arg: &'static str,
        label: &str,
        variant: u8,
        size: u8,
        icon: Option<&'static str>,
        click: fn(&'static str),
    ) -> Div {
        let action = [click as usize, arg.as_ptr() as usize, arg.len()];
        self.any_button_with(
            parent,
            arg,
            label,
            variant,
            size,
            false,
            icon,
            false,
            false,
            action,
            &BUTTON_FOR_CALLBACK,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button_for_icon_owned(
        &self,
        parent: Div,
        id: &'static str,
        arg: &str,
        label: &str,
        variant: u8,
        size: u8,
        icon: Option<&'static str>,
        click: fn(&str),
    ) -> Div {
        let [arg, len] = leaked_text::leak(arg);
        self.any_button_with(
            parent,
            id,
            label,
            variant,
            size,
            false,
            icon,
            false,
            false,
            [click as usize, arg, len],
            &OWNED_BUTTON_FOR_CALLBACK,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button_for_with(
        &self,
        parent: Div,
        arg: &'static str,
        label: &str,
        variant: u8,
        size: u8,
        disabled: bool,
        click: fn(&'static str),
    ) -> Div {
        let action = [click as usize, arg.as_ptr() as usize, arg.len()];
        self.any_button_with(
            parent,
            arg,
            label,
            variant,
            size,
            false,
            None,
            disabled,
            false,
            action,
            &BUTTON_FOR_CALLBACK,
        )
    }

    fn any_button(
        &self,
        parent: Div,
        id: &'static str,
        label: &str,
        variant: u8,
        action: [usize; 3],
        vtable: &'static CallbackVtable,
    ) -> Div {
        self.any_button_with(parent, id, label, variant, 1, false, None, false, false, action, vtable)
    }

    #[allow(clippy::too_many_arguments)]
    fn any_button_with(
        &self,
        mut parent: Div,
        id: &'static str,
        label: &str,
        variant: u8,
        size: u8,
        wide: bool,
        icon: Option<&'static str>,
        disabled: bool,
        tooltip: bool,
        action: [usize; 3],
        vtable: &'static CallbackVtable,
    ) -> Div {
        let controls = CONTROLS.get().unwrap();
        let builders = &controls.builders;
        let mut button = Button([0; 0x400]);
        let mut out = Div([0; 0x88]);
        let text = SharedString::owned(label);
        let icon = icon.and_then(|path| ICONS.get()?.iter().find(|(name, _)| name == path).map(|&(_, id)| id));
        // SAFETY: prepared builders consume native button and div buffers. The icon,
        // disabled and full width offsets were checked against the button size.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize, &SharedString) = transmute(builders.button_new);
                new(button.0.as_mut_ptr(), id.as_ptr(), id.len(), &text);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                builders.button_new,
                button.0.as_mut_ptr(),
                [
                    id.as_ptr() as usize,
                    id.len(),
                    &text as *const SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            button.0[builders.button_variant] = variant;
            button.0[controls.button_scale] = size;
            if let (true, Some(at)) = (wide, controls.button_wide) {
                button.0[at] = 1;
            }
            if let (Some(icon), Some(&(at, _))) = (icon, BUTTON_FIELDS.get()) {
                button.0[at..at + 2].copy_from_slice(&icon.to_le_bytes());
            }
            if let (true, Some(&(_, at))) = (disabled, BUTTON_FIELDS.get()) {
                button.0[at] = 1;
            }
            // With a position and no text Mana shows the label.
            if let (true, Some(&(_, position))) = (tooltip, modal::TOOLTIP.get()) {
                button.0[position] = 0;
            }
            if !disabled {
                self.callback(button.0.as_mut_ptr().add(builders.button_click), action, vtable);
            }
            let child_fn = BASICS.get().unwrap().div_child_button;
            if disabled && BUTTON_FIELDS.get().is_none() {
                let mut dimmed = self.style(self.div(), |style| {
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, 0.5f32);
                });
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(child_fn);
                    child(out.0.as_mut_ptr(), dimmed.0.as_mut_ptr(), button.0.as_mut_ptr());
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    child_fn,
                    out.0.as_mut_ptr(),
                    [
                        dimmed.0.as_mut_ptr() as usize,
                        button.0.as_mut_ptr() as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
                return self.child(parent, out);
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(child_fn);
                child(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), button.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                child_fn,
                out.0.as_mut_ptr(),
                [
                    parent.0.as_mut_ptr() as usize,
                    button.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        out
    }

    pub fn flex(&self, mut div: Div) -> Div {
        let mut out = Div([0; 0x88]);
        // SAFETY: the native builder moves the div into the return buffer.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let flex: extern "C" fn(*mut u8, *mut u8) = transmute(BASICS.get().unwrap().div_flex);
                flex(out.0.as_mut_ptr(), div.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_flex,
                out.0.as_mut_ptr(),
                [div.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
        }
        out
    }

    pub fn style(&self, mut div: Div, apply: impl FnOnce(Style)) -> Div {
        // SAFETY: the ActionRow style accessor returns this Div's live refinement.
        unsafe {
            let style_mut: extern "C" fn(*mut u8) -> *mut u8 = transmute(BASICS.get().unwrap().style_mut);
            apply(Style {
                ptr: style_mut(div.0.as_mut_ptr()),
                layout: &CONTROLS.get().unwrap().builders.layout,
            });
        }
        div
    }

    pub fn gap(&self, div: Div, gap: f32) -> Div {
        self.style(div, |style| style.px::<2>(style.layout.gap, gap))
    }

    pub fn stack(&self, gap: f32) -> Div {
        let div = self.gap(self.flex_col(self.flex(self.div())), gap);
        if cfg!(windows) {
            div
        } else {
            self.style(div, |style| style.width(1.0))
        }
    }

    pub fn center(&self, content: Div) -> Div {
        let content = self.style(content, |style| {
            style.width(1.0);
            style.px::<1>(style.layout.max_size, 740.0);
        });
        let root = self.style(self.stack(0.0), |style| {
            style.width(1.0);
            style.put(style.layout.align_items, 4u8);
        });
        self.child(root, content)
    }

    pub fn card(&self, gap: f32, padding: f32, color: [f32; 4], bordered: bool) -> Div {
        self.style(self.stack(gap), |style| {
            style.px::<4>(style.layout.padding, padding);
            style.px::<4>(style.layout.corner_radii, 6.0);
            if bordered {
                style.border();
            }
            style.background(color);
        })
    }

    pub fn divider(&self) -> Div {
        self.style(self.div(), |style| {
            style.px::<1>(style.layout.size + 8, 1.0);
            style.background([0.65, 0.05, 0.65, 0.18]);
        })
    }

    fn svg_layer(&self, div: Div, asset: &'static str, layout: impl FnOnce(&Style)) -> Div {
        self.hover_svg_layer(div, asset, None, layout)
    }

    // hover is the text color the svg takes while the pointer is over it.
    fn hover_svg_layer(
        &self,
        mut div: Div,
        asset: &'static str,
        hover: Option<[f32; 4]>,
        layout: impl FnOnce(&Style),
    ) -> Div {
        let controls = &CONTROLS.get().unwrap().builders;
        let basics = BASICS.get().unwrap();
        let Ok(svg) = &controls.svg else {
            return div;
        };
        let mut initial = Svg([0; 0x600]);
        let mut art = Svg([0; 0x600]);
        let mut element = [0u64; 4];
        // SAFETY: all builders and their buffers follow the native bundled SVG path.
        unsafe {
            let push: extern "C" fn(*mut u8, *mut u64) = transmute(basics.push);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8) = transmute(svg.new);
                let path: extern "C" fn(*mut u8, *mut u8, *const u8, usize) = transmute(svg.path);
                new(initial.0.as_mut_ptr(), basics.location as *const u8);
                path(art.0.as_mut_ptr(), initial.0.as_mut_ptr(), asset.as_ptr(), asset.len());
            }
            #[cfg(target_arch = "aarch64")]
            {
                arm64::call_sret(svg.new, initial.0.as_mut_ptr(), [basics.location, 0, 0, 0, 0, 0, 0, 0]);
                arm64::call_sret(
                    svg.path,
                    art.0.as_mut_ptr(),
                    [
                        initial.0.as_mut_ptr() as usize,
                        asset.as_ptr() as usize,
                        asset.len(),
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
            let ptr = art.0.as_ptr().add(svg.style_box).cast::<*mut u8>().read_unaligned();
            let style = Style {
                ptr,
                layout: &controls.layout,
            };
            style.put(style.layout.position, 1u8);
            style.put(style.layout.text_color, 1u32);
            style.put(style.layout.text_color + 4, [0.0f32, 0.0, 1.0, 1.0]);
            layout(&style);
            if let (Some(color), Some(&(default, offset, _, _, size))) = (hover, HOVER.get()) {
                // gpui owns the Box<StyleRefinement> and frees it with the element.
                let allocate: extern "C" fn(usize, usize) -> *mut u8 = transmute(controls.allocate);
                let refinement = allocate(size, 8);
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let default: extern "C" fn(*mut u8) = transmute(default);
                    default(refinement);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(default, refinement, [0; 8]);
                let hover = Style {
                    ptr: refinement,
                    layout: &controls.layout,
                };
                hover.put(hover.layout.text_color, 1u32);
                hover.put(hover.layout.text_color + 4, color);
                art.0
                    .as_mut_ptr()
                    .add(offset)
                    .cast::<*mut u8>()
                    .write_unaligned(refinement);
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let into_any: extern "C" fn(*mut u64, *mut u8) = transmute(svg.into_any);
                into_any(element.as_mut_ptr(), art.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                svg.into_any,
                element.as_mut_ptr().cast(),
                [art.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
            push(div.0.as_mut_ptr().add(basics.children), element.as_mut_ptr());
        }
        div
    }

    pub fn recognition_card(&self, pattern: &'static str, mascot: &'static str, height: f32, color: [f32; 4]) -> Div {
        let card = self.style(
            self.card(7.0, if cfg!(windows) { 20.0 } else { 18.0 }, color, true),
            |style| {
                style.px::<1>(style.layout.min_size + 8, height);
                style.put(style.layout.overflow, [2u8; 2]); // Hidden in both axes.
            },
        );
        let card = self.svg_layer(card, pattern, |style| {
            let percent = |fraction: f32| (u64::from(fraction.to_bits()) << 32) | 2;
            style.px::<4>(style.layout.inset, 0.0);
            style.put(style.layout.size, [percent(1.0); 2]);
            style.put(style.layout.text_color + 4, [0.0f32, 0.0, 1.0, 0.70]);
        });
        let mascot = self.style(self.image(mascot, 56.0), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 24.0);
            style.px::<1>(style.layout.inset + 8, 22.0);
        });
        self.child(card, mascot)
    }

    pub fn button_image(&self, node: &serde_json::Value, box_size: f32) -> Option<(Div, f32)> {
        let light = node["imageLight"]
            .as_str()
            .filter(|_| crate::components::theme_engine::light_theme(IMAGE_APP.get() as *const c_void));
        let asset = light.or(node["image"].as_str())?;
        let platform = asset.starts_with("platforms/") && asset.ends_with(".svg");
        let bundled = asset.ends_with(".png") && crate::components::artwork::has(asset);
        if node["disabled"] == true || !(platform || bundled) {
            return None;
        }
        let raster = CONTROLS.get()?.builders.raster.as_ref().ok()?;
        if matches!(raster.last, RasterArg::App) && IMAGE_APP.get() == 0 {
            return None;
        }
        let size = node["imageSize"].as_f64().map(|size| size.clamp(1.0, 128.0) as f32);
        Some((self.image(asset, size.unwrap_or(16.0)), size.unwrap_or(box_size)))
    }

    pub fn image(&self, asset: &str, size: f32) -> Div {
        self.raster(asset, [size; 2], 0.0, false, None)
    }

    pub fn rounded_image(&self, asset: &str, size: f32) -> Div {
        self.raster(asset, [size; 2], size / 2.0, false, None)
    }

    pub fn rounded_image_with_radius(&self, asset: &str, size: f32, radius: f32) -> Div {
        self.raster(asset, [size; 2], radius, false, None)
    }

    pub fn raster_image(&self, asset: &str, size: f32, radius: f32) -> Div {
        self.raster(asset, [size; 2], radius, false, None)
    }

    pub fn animated_cover_image(&self, asset: &str, size: f32, radius: f32, id: u64) -> Div {
        self.raster(asset, [size; 2], radius, true, Some(id))
    }

    pub fn cover_image(&self, asset: &str, width: f32, height: f32) -> Div {
        self.raster(asset, [width, height], 0.0, true, None)
    }

    pub(crate) fn animated_cover_fill_width(&self, asset: &str, height: f32, radius: f32, id: u64) -> Div {
        let width = (u64::from(1.0f32.to_bits()) << 32) | 2;
        let height = u64::from((height * zoom()).to_bits()) << 32;
        self.sized_raster(asset, [width, height], radius, true, Some(id))
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn fill_image(&self, asset: &str, radius: f32, cover: bool, tint: Option<[f32; 4]>) -> Div {
        let full = [(u64::from(1.0f32.to_bits()) << 32) | 2; 2];
        let fill = |style: &Style| {
            style.put(style.layout.position, 1u8);
            style.px::<4>(style.layout.inset, 0.0);
        };
        let image = self.style(self.sized_raster(asset, full, radius, cover, None), |style| {
            fill(&style)
        });
        let Some(tint) = tint else { return image };
        let shade = self.style(self.div(), |style| {
            fill(&style);
            style.put(style.layout.size, full);
            style.background(tint);
            if radius > 0.0 {
                style.px::<4>(style.layout.corner_radii, radius);
            }
        });
        self.child(image, shade)
    }

    pub fn wide_image(&self, asset: &str, width: f32, height: f32) -> Div {
        self.raster(asset, [width, height], 0.0, false, None)
    }

    // A full width card with a picture behind its content, which sits in the middle of the height.
    pub fn picture_card(&self, asset: &str, height: f32, padding: f32, radius: f32) -> Div {
        let card = self.style(self.stack(2.0), |style| {
            style.width(1.0);
            style.px::<1>(style.layout.min_size + 8, height);
            style.px::<4>(style.layout.padding, padding);
            style.px::<4>(style.layout.corner_radii, radius);
            style.put(style.layout.justify_content, 4u8);
            style.put(style.layout.overflow, [2u8; 2]);
        });
        let full = [percent_length(1.0); 2];
        let picture = self.style(self.sized_raster(asset, full, radius, true, None), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<4>(style.layout.inset, 0.0);
        });
        self.child(card, picture)
    }

    fn raster(&self, asset: &str, size: [f32; 2], radius: f32, cover: bool, animation_id: Option<u64>) -> Div {
        let size = size.map(|side| u64::from((side * zoom()).to_bits()) << 32);
        self.sized_raster(asset, size, radius, cover, animation_id)
    }

    fn sized_raster(&self, asset: &str, size: [u64; 2], radius: f32, cover: bool, _animation_id: Option<u64>) -> Div {
        let mut layer = self.style(self.div(), |style| style.put(style.layout.size, size));
        let controls = &CONTROLS.get().unwrap().builders;
        let Ok(raster) = &controls.raster else {
            return layer;
        };
        let last = match raster.last {
            RasterArg::Location => BASICS.get().unwrap().location,
            RasterArg::App => IMAGE_APP.get(),
        };
        if last == 0 {
            if IMAGE_SKIP_LOGGED.set(()).is_ok() {
                crate::log("settings: images skipped, no app outside a native render");
            }
            return layer;
        }
        let mut img = Svg([0; 0x600]);
        let mut out = Div([0; 0x88]);
        // The source builder writes a 32 byte image source, the buffer leaves room for growth.
        let mut source = [0usize; 8];
        // SAFETY: the decoded builders construct and consume the host Img. The source builder, or the constructor on
        // older builds, copies the path into the Img's own image source, so the path only has to live for the call.
        // The constructor moves the source into the Img. The last argument is what the balance card passes there:
        // its Location, or the App.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            if let Some(build) = raster.source {
                let build: extern "C" fn(*mut usize, *const u8, usize) = transmute(build);
                build(source.as_mut_ptr(), asset.as_ptr(), asset.len());
                let new: extern "C" fn(*mut u8, *const usize, usize) = transmute(raster.construct);
                new(img.0.as_mut_ptr(), source.as_ptr(), last);
            } else {
                let new: extern "C" fn(*mut u8, *const u8, usize, usize) = transmute(raster.construct);
                new(img.0.as_mut_ptr(), asset.as_ptr(), asset.len(), last);
            }
            #[cfg(target_arch = "aarch64")]
            if let Some(build) = raster.source {
                arm64::call_sret(
                    build,
                    source.as_mut_ptr().cast(),
                    [asset.as_ptr() as usize, asset.len(), 0, 0, 0, 0, 0, 0],
                );
                arm64::call_sret(
                    raster.construct,
                    img.0.as_mut_ptr(),
                    [source.as_ptr() as usize, last, 0, 0, 0, 0, 0, 0],
                );
            } else {
                arm64::call_sret(
                    raster.construct,
                    img.0.as_mut_ptr(),
                    [asset.as_ptr() as usize, asset.len(), last, 0, 0, 0, 0, 0],
                );
            }
            #[cfg(all(windows, target_arch = "x86_64"))]
            if let (Some(id), Some(&(_, offset, ..))) = (_animation_id, DISMISS.get()) {
                // Img and Div start with GPUI's Interactivity. A native Img needs an
                // ElementId to keep its frame index and schedule further frames.
                if offset.checked_add(16).is_some_and(|end| end <= raster.style_box) {
                    let field = img.0.as_mut_ptr().add(offset);
                    if field.read() == 0xff {
                        field.add(8).cast::<u64>().write_unaligned(id);
                        field.write(1); // ElementId::Integer
                    }
                }
            }
            if let Some(offset) = raster.object_fit.filter(|_| cover) {
                let fit = img.0.as_mut_ptr().add(offset);
                if fit.read() == 1 {
                    fit.write(2); // ObjectFit::Cover
                }
            }
            let ptr = img.0.as_ptr().add(raster.style_box).cast::<*mut u8>().read_unaligned();
            let style = Style {
                ptr,
                layout: &controls.layout,
            };
            style.put(controls.layout.size, size);
            if radius > 0.0 {
                style.px::<4>(controls.layout.corner_radii, radius);
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let add: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(raster.add);
                add(out.0.as_mut_ptr(), layer.0.as_mut_ptr(), img.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                raster.add,
                out.0.as_mut_ptr(),
                [
                    layer.0.as_mut_ptr() as usize,
                    img.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        out
    }

    /// # Safety
    /// A non-null window must be borrowed from the current native render callback.
    pub(super) unsafe fn layout_viewport(window: *mut c_void) -> Option<[f32; 2]> {
        #[cfg(any(
            all(any(windows, target_os = "linux"), target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        ))]
        {
            // SAFETY: the caller borrows the native Window until the render returns.
            let size = unsafe { surface_scene::viewport_size(window as usize) }?;
            let scale = zoom();
            (scale.is_finite() && scale > 0.0).then(|| size.map(|side| side / scale))
        }
        #[cfg(not(any(
            all(any(windows, target_os = "linux"), target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        )))]
        {
            let _ = window;
            None
        }
    }

    pub fn hover_icon(&self, asset: &'static str, size: f32, color: [f32; 4], hover: [f32; 4]) -> Div {
        let group = self.style(self.div(), |style| style.px::<2>(style.layout.size, size));
        self.hover_svg_layer(group, asset, Some(hover), |style| {
            style.px::<4>(style.layout.inset, 0.0);
            style.px::<2>(style.layout.size, size);
            style.put(style.layout.text_color + 4, color);
        })
    }

    pub fn has_icon(&self, path: &str) -> bool {
        if path.starts_with("equicord/") && path.ends_with(".svg") {
            return crate::components::artwork::has(path);
        }
        if !(path.starts_with("icons/") && path.ends_with(".svg")) {
            return false;
        }
        match ICON_SET.get() {
            Some(set) => set.contains(path),
            None => true,
        }
    }

    pub fn icon_id(path: &str) -> Option<u16> {
        ICONS.get()?.iter().find(|(name, _)| name == path).map(|&(_, id)| id)
    }

    pub fn style_at(ptr: *mut u8) -> Option<Style> {
        CONTROLS.get().map(|controls| Style {
            ptr,
            layout: &controls.builders.layout,
        })
    }

    pub fn valid_icon(&self, meta: &serde_json::Value) -> Option<&'static str> {
        let path = meta["icon"].as_str().filter(|path| self.has_icon(path))?;
        let known = ICON_SET.get().and_then(|set| set.get(path));
        known.map(String::as_str).or_else(|| interned_asset(path).ok())
    }

    /// Resolve Discord-native HSLA `(base, hover, optional_bg)` colors from plugin slot metadata
    /// (`active?: boolean`, `color?: "default" | "brand" | "danger" | "positive" | "muted"`).
    pub fn slot_icon_colors(meta: &serde_json::Value) -> ([f32; 4], [f32; 4], Option<[f32; 4]>) {
        let active = meta["active"].as_bool().unwrap_or(false);
        let color = meta["color"].as_str().unwrap_or("");
        if let Some([h, s, l, a]) = crate::components::plugin_modal::hex_to_hsla(color) {
            let bg = active.then_some([h, s, l, 0.18]);
            return ([h, s, l, a], [h, s, (l + 0.1).min(1.0), a], bg);
        }
        match color {
            "danger" | "red" => (
                [0.0, 0.82, 0.64, 1.0],
                [0.0, 0.90, 0.74, 1.0],
                if active { Some([0.0, 0.78, 0.56, 0.18]) } else { None },
            ),
            "positive" | "success" | "green" => (
                [0.40, 0.66, 0.52, 1.0],
                [0.40, 0.74, 0.64, 1.0],
                if active { Some([0.40, 0.65, 0.45, 0.18]) } else { None },
            ),
            "brand" | "primary" => (
                [0.65, 0.86, 0.68, 1.0],
                [0.65, 0.92, 0.78, 1.0],
                if active { Some([0.65, 0.72, 0.60, 0.20]) } else { None },
            ),
            "muted" => ([0.0, 0.0, 0.52, 1.0], [0.0, 0.0, 0.82, 1.0], None),
            _ if active => (
                [0.65, 0.86, 0.68, 1.0],
                [0.0, 0.0, 1.0, 1.0],
                Some([0.65, 0.72, 0.60, 0.18]),
            ),
            _ => ([0.0, 0.0, 0.73, 1.0], [0.0, 0.0, 1.0, 1.0], None),
        }
    }

    /// Resolve Mana button variant for labeled fallback buttons from slot metadata.
    /// Mana variants: 0 = Primary (brand), 1 = Secondary, 2 = Danger, 4 = Positive.
    pub fn slot_button_variant(meta: &serde_json::Value) -> u8 {
        match meta["color"].as_str().unwrap_or("") {
            "danger" | "red" => 2,
            "positive" | "success" | "green" => 4,
            "brand" | "primary" => 0,
            _ if meta["active"].as_bool() == Some(true) => 0,
            _ => 1,
        }
    }

    /// Render a crisp Discord-native icon-only button matching Phoenix's toolbar/rail controls.
    /// An invisible Mana button covers the full `box_size x box_size` hitbox for reliable click
    /// dispatch while the bundled Discord SVG icon renders centered on top with hover tinting.
    #[allow(clippy::too_many_arguments)]
    pub fn slot_icon_button(
        &self,
        arg: &'static str,
        tooltip: &str,
        icon: &'static str,
        box_size: f32,
        icon_size: f32,
        radius: f32,
        color: [f32; 4],
        hover: [f32; 4],
        bg: Option<[f32; 4]>,
        click: fn(&'static str),
    ) -> Div {
        let glyph = self.hover_icon(icon, icon_size, color, hover);
        self.slot_glyph_button(arg, tooltip, glyph, box_size, radius, bg, click)
    }

    /// An invisible button over the whole of the div it is put in, for the tooltip and the click.
    pub fn cover_button(&self, arg: &'static str, tooltip: &str, size: u8, click: fn(&'static str)) -> Div {
        let action = [click as usize, arg.as_ptr() as usize, arg.len()];
        self.cover(arg, tooltip, size, action, &BUTTON_FOR_CALLBACK)
    }

    pub fn cover_button_owned(&self, id: &'static str, arg: &str, tooltip: &str, size: u8, click: fn(&str)) -> Div {
        let [arg, len] = leaked_text::leak(arg);
        self.cover(
            id,
            tooltip,
            size,
            [click as usize, arg, len],
            &OWNED_BUTTON_FOR_CALLBACK,
        )
    }

    fn cover(
        &self,
        id: &'static str,
        tooltip: &str,
        size: u8,
        action: [usize; 3],
        vtable: &'static CallbackVtable,
    ) -> Div {
        let button = self.any_button_with(
            self.div(),
            id,
            tooltip,
            1,
            size,
            true,
            None,
            false,
            !tooltip.is_empty(),
            action,
            vtable,
        );
        self.style(self.flex(button), |style| {
            style.put(style.layout.align_items, 4u8); // Center
            style.put(style.layout.justify_content, 4u8); // Center
            style.put(style.layout.position, 1u8); // Absolute
            style.px::<4>(style.layout.inset, 0.0);
            style.put(style.layout.overflow, [2u8; 2]); // Hidden
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, 0.0f32);
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slot_glyph_button(
        &self,
        arg: &'static str,
        tooltip: &str,
        glyph: Div,
        box_size: f32,
        radius: f32,
        bg: Option<[f32; 4]>,
        click: fn(&'static str),
    ) -> Div {
        let button = self.cover_button(arg, tooltip, Self::cover_size(box_size), click);
        self.glyph_area(button, glyph, box_size, radius, bg)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slot_glyph_button_owned(
        &self,
        id: &'static str,
        arg: &str,
        tooltip: &str,
        glyph: Div,
        box_size: f32,
        radius: f32,
        bg: Option<[f32; 4]>,
        click: fn(&str),
    ) -> Div {
        let button = self.cover_button_owned(id, arg, tooltip, Self::cover_size(box_size), click);
        self.glyph_area(button, glyph, box_size, radius, bg)
    }

    fn cover_size(box_size: f32) -> u8 {
        if box_size >= 36.0 {
            2
        } else if box_size >= 28.0 {
            1
        } else {
            0
        }
    }

    fn glyph_area(&self, button: Div, glyph: Div, box_size: f32, radius: f32, bg: Option<[f32; 4]>) -> Div {
        let area = self.style(self.flex(self.div()), |style| {
            style.px::<2>(style.layout.size, box_size);
            style.flex_shrink(0.0);
            style.put(style.layout.align_items, 4u8); // Center
            style.put(style.layout.justify_content, 4u8); // Center
            if radius > 0.0 {
                style.px::<4>(style.layout.corner_radii, radius);
            }
            if let Some(bg) = bg {
                style.background(bg);
            }
        });
        let area = self.hover_background(area, [0.0, 0.0, 1.0, 0.10]);
        self.child(self.child(area, button), glyph)
    }

    /// Same as `slot_icon_button`, with an optional diagonal `icons/Slash.svg` overlay drawn on top
    /// (matches Stable's red slashed game controller when GameActivityToggle is disabled).
    #[allow(clippy::too_many_arguments)]
    pub fn slot_icon_button_slashed(
        &self,
        arg: &'static str,
        tooltip: &str,
        icon: &'static str,
        slashed: bool,
        box_size: f32,
        icon_size: f32,
        radius: f32,
        lift: f32,
        color: [f32; 4],
        hover: [f32; 4],
        bg: Option<[f32; 4]>,
        click: fn(&'static str),
    ) -> Div {
        let glyph = self.style(self.hover_icon(icon, icon_size, color, hover), |style| {
            style.px::<1>(style.layout.inset, -lift);
        });
        let mut area = self.slot_glyph_button(arg, tooltip, glyph, box_size, radius, bg, click);
        if slashed {
            let slash = self.style(self.hover_icon("icons/Slash.svg", icon_size, color, hover), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<4>(style.layout.inset, (box_size - icon_size) * 0.5);
                style.px::<1>(style.layout.inset, (box_size - icon_size) * 0.5 - lift);
            });
            area = self.child(area, slash);
        }
        area
    }

    pub fn card_text(&self, text: &str, size: f32, bold: bool, dark: bool) -> Div {
        let color = [0.0, 0.0, if dark { 0.10 } else { 1.0 }, 1.0];
        let line = self.text(
            text,
            if cfg!(windows) { size } else { size + 3.0 },
            if bold { 700.0 } else { 0.0 },
            color,
        );
        self.style(line, |style| style.width(0.80))
    }

    pub fn text(&self, text: &str, size: f32, weight: f32, color: [f32; 4]) -> Div {
        self.text_shared(SharedString::owned(text), size, weight, color)
    }

    pub fn text_shared(&self, text: SharedString, size: f32, weight: f32, color: [f32; 4]) -> Div {
        let line = self.style(self.div(), |style| {
            style.px::<1>(style.layout.font_size, size);
            if weight > 0.0 {
                style.put(style.layout.font_weight, 1u32);
                style.put(style.layout.font_weight + 4, weight);
            }
            style.put(style.layout.text_color, 1u32);
            style.put(style.layout.text_color + 4, color);
        });
        self.text_child(line, text)
    }

    fn text_child(&self, mut line: Div, mut text: SharedString) -> Div {
        let mut out = Div([0; 0x88]);
        // SAFETY: the native builder appends the borrowed string element and moves the Div to out.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let add: extern "C" fn(*mut u8, *mut u8, *mut SharedString) =
                    transmute(BASICS.get().unwrap().div_child_text);
                add(out.0.as_mut_ptr(), line.0.as_mut_ptr(), &mut text);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_child_text,
                out.0.as_mut_ptr(),
                [
                    line.0.as_mut_ptr() as usize,
                    &mut text as *mut SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        out
    }

    #[allow(clippy::type_complexity)]
    pub fn action_row(
        &self,
        equal_width: bool,
        backplate: Option<[f32; 4]>,
        actions: &[(&'static str, &'static str, f32, fn())],
    ) -> Div {
        self.action_row_sized(equal_width.then(|| actions.len().max(1)), backplate, actions)
    }

    #[allow(clippy::type_complexity)]
    pub fn action_grid(&self, columns: usize, actions: &[(&'static str, &'static str, f32, fn())]) -> Div {
        let columns = columns.max(1);
        let mut grid = self.stack(0.0);
        for chunk in actions.chunks(columns) {
            grid = self.child(grid, self.action_row_sized(Some(columns), None, chunk));
        }
        grid
    }

    #[allow(clippy::type_complexity)]
    fn action_row_sized(
        &self,
        columns: Option<usize>,
        backplate: Option<[f32; 4]>,
        actions: &[(&'static str, &'static str, f32, fn())],
    ) -> Div {
        let equal_width = columns.is_some();
        let mut row = self.style(self.flex(self.div()), |style| {
            if cfg!(windows) {
                style.px::<2>(style.layout.gap, if equal_width { 0.0 } else { 8.0 });
            } else {
                style.px::<2>(style.layout.gap, 6.0);
                if equal_width {
                    style.put(style.layout.flex_wrap, 1u8);
                }
            }
        });
        let (icon_width, icon_size) = if cfg!(windows) { (28.0, 18.0) } else { (20.0, 14.0) };
        for &(label, icon, label_width, click) in actions {
            let mut cell = self.div();
            if let Some(cols) = columns {
                cell = self.style(cell, |style| {
                    if cfg!(windows) {
                        style.width(1.0 / cols.max(1) as f32);
                        style.px::<4>(style.layout.padding, 3.0);
                    } else {
                        style.px::<1>(style.layout.flex_basis, 0.0);
                        style.put(style.layout.flex_grow, (u64::from(1.0f32.to_bits()) << 32) | 1);
                        style.px::<1>(style.layout.min_size, 200.0);
                    }
                });
            }
            if let Some(color) = backplate {
                cell = self.style(cell, |style| {
                    style.px::<4>(style.layout.corner_radii, 6.0);
                    style.background(color);
                });
            }
            let button = self.button(cell, label, 1, click);
            if icon.is_empty() {
                row = self.child(row, button);
                continue;
            }
            let layer = self.style(self.flex(self.div()), |style| {
                style.put(style.layout.position, 1u8);
                style.px::<4>(style.layout.inset, 0.0);
                style.put(style.layout.align_items, 4u8);
                style.put(style.layout.justify_content, 4u8);
            });
            let group = self.style(self.div(), |style| {
                style.px::<1>(style.layout.size, label_width + icon_width);
                style.px::<1>(style.layout.size + 8, icon_size);
            });
            let glyph = self.svg_layer(group, icon, |style| {
                style.px::<4>(style.layout.inset, 0.0);
                if label.ends_with('\u{2003}') {
                    style.px::<1>(style.layout.inset + 24, label_width + icon_width - icon_size);
                }
                style.px::<2>(style.layout.size, icon_size);
                if icon == "icons/HeartOutline.svg" {
                    style.put(style.layout.text_color + 4, [0.91f32, 0.75, 0.71, 1.0]);
                }
            });
            row = self.child(row, self.child(button, self.child(layer, glyph)));
        }
        row
    }

    pub fn switch_row(
        &self,
        id: &'static str,
        title: &str,
        description: &str,
        checked: bool,
        change: fn(&'static str, bool),
    ) -> Div {
        self.switch_with(id, title, description, checked, false, change)
    }

    // A disabled switch never calls change. Without the native flag it is dimmed instead.
    pub fn switch_with(
        &self,
        id: &'static str,
        title: &str,
        description: &str,
        checked: bool,
        disabled: bool,
        change: fn(&'static str, bool),
    ) -> Div {
        self.switch_with_action(
            id,
            title,
            description,
            checked,
            disabled,
            SwitchAction::fixed(id, change),
        )
    }

    /// A switch that calls `change` when it is not disabled. A disabled switch never calls it.
    pub fn switch_with_action(
        &self,
        id: &'static str,
        title: &str,
        description: &str,
        checked: bool,
        disabled: bool,
        mut change: SwitchAction,
    ) -> Div {
        if disabled {
            change.action[0] = (|_, _| {}) as fn(&str, bool) as usize;
        }
        self.any_switch(id, title, description, checked, disabled, change)
    }

    #[allow(clippy::too_many_arguments)]
    fn any_switch(
        &self,
        id: &'static str,
        title: &str,
        description: &str,
        checked: bool,
        disabled: bool,
        change: SwitchAction,
    ) -> Div {
        let controls = CONTROLS.get().unwrap();
        let mut switch = Switch([0; size_of::<Switch>()]);
        let mut out = Div([0; 0x88]);
        let ptr = switch.0.as_mut_ptr();
        // SAFETY: the identified optional strings and callback are empty in Switch::new.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize, u8) -> *mut u8 =
                    transmute(controls.builders.switch_new);
                new(ptr, id.as_ptr(), id.len(), checked as u8);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                controls.builders.switch_new,
                ptr,
                [id.as_ptr() as usize, id.len(), usize::from(checked), 0, 0, 0, 0, 0],
            );
            if !title.is_empty() {
                ptr.add(controls.switch_label)
                    .cast::<SharedString>()
                    .write_unaligned(SharedString::owned(title));
                ptr.add(controls.switch_description)
                    .cast::<SharedString>()
                    .write_unaligned(SharedString::owned(description));
            }
            if let (true, Some(&at)) = (disabled, SWITCH_DISABLED.get()) {
                *ptr.add(at) = 1;
            }
            self.callback(ptr.add(controls.builders.switch_change), change.action, change.vtable);
            #[cfg(not(target_arch = "aarch64"))]
            {
                let into_div: extern "C" fn(*mut u8, *mut u8) -> *mut u8 = transmute(controls.builders.switch_into_div);
                into_div(out.0.as_mut_ptr(), ptr);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                controls.builders.switch_into_div,
                out.0.as_mut_ptr(),
                [ptr as usize, 0, 0, 0, 0, 0, 0, 0],
            );
        }
        if !disabled || SWITCH_DISABLED.get().is_some() {
            return out;
        }
        self.style(out, |style| {
            style.put(style.layout.opacity, 1u32);
            style.put(style.layout.opacity + 4, 0.5f32);
        })
    }

    pub fn div(&self) -> Div {
        let basics = BASICS.get().unwrap();
        let mut d = Div([0u8; 0x88]);
        // SAFETY: calling Discord's div_new with its native ABI.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: extern "C" fn(*mut u8, *const u8) -> *mut u8 = transmute(basics.div_new);
                f(d.0.as_mut_ptr(), basics.location as *const u8);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(basics.div_new, d.0.as_mut_ptr(), [basics.location, 0, 0, 0, 0, 0, 0, 0]);
        }
        d
    }

    pub fn flex_col(&self, mut d: Div) -> Div {
        let mut out = Div([0u8; 0x88]);
        // SAFETY: div_flex_col(sret, self); copies the 0x88 handle self->sret.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: extern "C" fn(*mut u8, *mut u8) -> *mut u8 = transmute(BASICS.get().unwrap().flex_col);
                f(out.0.as_mut_ptr(), d.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().flex_col,
                out.0.as_mut_ptr(),
                [d.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
        }
        out
    }

    pub fn text_block(&self, title: SharedString, subtitle: SharedString) -> Div {
        if !cfg!(windows) {
            let mut block = self.stack(4.0);
            block = self.child(block, self.text_shared(title, 16.0, 700.0, [0.0, 0.0, 1.0, 1.0]));
            block = self.child(block, self.text_shared(subtitle, 13.0, 0.0, [0.0, 0.0, 0.72, 1.0]));
            return block;
        }
        let mut out = Div([0u8; 0x88]);
        // SAFETY: text_block(sret, *const SharedString, *const SharedString).
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: extern "C" fn(*mut u8, *const SharedString, *const SharedString) -> *mut u8 =
                    transmute(BASICS.get().unwrap().text_block);
                f(out.0.as_mut_ptr(), &title, &subtitle);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().text_block,
                out.0.as_mut_ptr(),
                [
                    &title as *const SharedString as usize,
                    &subtitle as *const SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        out
    }

    pub fn child(&self, mut parent: Div, mut child: Div) -> Div {
        let mut out = Div([0u8; 0x88]);
        // SAFETY: div_child_div(sret, self, child); child is converted and pushed
        // into self's children, then self is copied to sret.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8 = transmute(BASICS.get().unwrap().div_child);
                f(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), child.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_child,
                out.0.as_mut_ptr(),
                [
                    parent.0.as_mut_ptr() as usize,
                    child.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        out
    }

    pub fn push_any(&self, mut parent: Div, mut element: [u64; 4]) -> Div {
        let basics = BASICS.get().unwrap();
        // SAFETY: `element` is an initialized 32-byte GPUI AnyElement moved into `parent`'s
        // children vector via Phoenix's native `Vec<AnyElement>::push`.
        unsafe {
            let push: extern "C" fn(*mut u8, *mut u64) = transmute(basics.push);
            push(parent.0.as_mut_ptr().add(basics.children), element.as_mut_ptr());
        }
        parent
    }

    #[allow(clippy::wrong_self_convention)]
    pub fn into_any(&self, mut d: Div, sret: *mut u8) {
        // SAFETY: sret points at the 32-byte AnyElement slot handed to the hook.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let f: extern "C" fn(*mut u8, *mut u8) -> *mut u8 = transmute(BASICS.get().unwrap().into_any);
                f(sret, d.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().into_any,
                sret,
                [d.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
            if DIV_VTABLE.load(Ordering::Relaxed) == 0 {
                let vt = sret.cast::<u64>().add(2).read_unaligned() as usize;
                if vt != 0 {
                    DIV_VTABLE.store(vt, Ordering::Release);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Id, Offset, Pins, Size};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SWITCH: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn banner_frame_keeps_16_9_within_the_column_maximum() {
        let fraction = |encoded: u64| {
            assert_eq!(encoded as u32, 2);
            f32::from_bits((encoded >> 32) as u32)
        };
        let width_scale = fraction(percent_length(1.0));
        let height_scale = fraction(percent_length(9.0 / 16.0));
        assert_eq!(width_scale, 1.0);
        assert_eq!(height_scale, 9.0 / 16.0);
        for &(available_width, zoom) in &[(740.0f32, 1.0f32), (636.0, 1.1), (480.0, 1.25), (320.0, 2.0)] {
            let column = available_width.min(740.0) * zoom;
            let width = width_scale * column;
            let height = height_scale * column;
            assert!((width / height - 16.0 / 9.0).abs() < 1e-5);
            assert!(width <= 740.0 * zoom);
            assert!(height <= 740.0 * 9.0 / 16.0 * zoom);
        }
    }

    fn change(id: &'static str, checked: bool) {
        SWITCH.store(id.len() * 2 + usize::from(checked), Ordering::Relaxed);
    }

    static PRESSED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

    fn press(arg: &str) {
        *PRESSED.lock().unwrap() = arg.to_owned();
    }

    #[test]
    fn a_slot_icon_takes_a_hex_color() {
        let (color, _, bg) = Gpui::slot_icon_colors(&serde_json::json!({ "color": "#ff0000" }));
        assert_eq!((color, bg), ([0.0, 1.0, 0.5, 1.0], None));
        let (color, ..) = Gpui::slot_icon_colors(&serde_json::json!({ "color": "#nothex" }));
        assert_eq!(color, Gpui::slot_icon_colors(&serde_json::Value::Null).0);
    }

    #[test]
    fn an_owned_button_hands_its_copy_to_the_handler_and_frees_it() {
        let arg = String::from("remove:390884143749136386");
        let [text, len] = leaked_text::leak(&arg);
        let mut action = [press as fn(&str) as usize, text, len];
        drop(arg);
        leaked_text::take_freed();
        // SAFETY: the vtable's call and drop take this action, which `leaked_text::leak` filled. The drop runs once,
        // as Phoenix does when it drops the button.
        unsafe {
            let call: unsafe extern "C-unwind" fn(*const [usize; 3], *const c_void, *mut c_void, *mut c_void) =
                transmute(OWNED_BUTTON_FOR_CALLBACK.call);
            call(&action, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
            (OWNED_BUTTON_FOR_CALLBACK.drop)((&raw mut action).cast());
        }
        assert_eq!(*PRESSED.lock().unwrap(), "remove:390884143749136386");
        assert_eq!(leaked_text::take_freed(), [[text, len]]);
    }

    #[test]
    fn switch_callback_forwards_id_and_value() {
        let id = "abc";
        let action = [
            change as fn(&'static str, bool) as usize,
            id.as_ptr() as usize,
            id.len(),
        ];
        let invoke: unsafe extern "C" fn(*const [usize; 3], bool, *mut c_void, *mut c_void) =
            unsafe { transmute(SWITCH_CALLBACK.call_mut) };
        unsafe { invoke(&action, true, std::ptr::null_mut(), std::ptr::null_mut()) };
        assert_eq!(SWITCH.load(Ordering::Relaxed), 7);
    }

    #[test]
    fn locates_hover_style() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let basics = locate::basics(&image).unwrap();
            let (default, style, behaviour, scroll, size, group, _) =
                prepare_hover(&image, basics.text_block, basics.div_new).unwrap();
            let (group, group_hover) = group.unwrap();
            let mut pins = Pins::open(&image, "gpui.hover");
            pins.address("default_style", default);
            pins.pin("style_offset", Offset(style));
            pins.pin("behaviour_offset", Offset(behaviour));
            pins.pin("scroll_offset", scroll.map(Offset));
            pins.pin("style_size", Size(size));
            pins.pin("group_offset", Offset(group));
            pins.pin("group_hover_offset", Offset(group_hover));
        }
    }

    #[test]
    fn notify_reads_only_the_two_id_halves_before_its_first_call() {
        const CALL: [u8; 5] = [0xE8, 0, 0, 0, 0];
        let args = [Register::RCX, Register::RDX, Register::R8, Register::R9];
        let args32 = [Register::ECX, Register::EDX, Register::R8D, Register::R9D];
        let check = |head: &[u8]| {
            let code: Vec<Instruction> =
                Decoder::with_ip(64, &[head, &CALL[..]].concat(), 0x1000, DecoderOptions::NONE)
                    .into_iter()
                    .collect();
            entity_id_halves(&code, args, args32)
        };
        let copies = [0x45, 0x89, 0xC6, 0x41, 0x89, 0xD7, 0x48, 0x89, 0xCF];
        assert_eq!(check(&copies), Ok(()));
        let reused = [
            0x45, 0x89, 0xC1, 0x41, 0x89, 0xD0, 0x48, 0x8D, 0x91, 0x78, 0x05, 0, 0, 0x44, 0x89, 0x8D, 0x84, 0, 0, 0,
        ];
        assert_eq!(check(&reused), Ok(()));
        assert_eq!(
            check(&[0x48, 0x89, 0xD6]),
            Err("0x1000 reads a whole id argument".to_owned())
        );
        assert_eq!(check(&[0x84, 0xD2]), Err("0x1000 reads a whole id argument".to_owned()));
        assert_eq!(
            check(&[]),
            Err("0x1000 does not read both id halves before its first call".to_owned())
        );
        assert_eq!(
            check(&[&copies[..], &[0x4C, 0x89, 0xC8]].concat()),
            Err("0x1000 reads a fourth argument".to_owned())
        );
    }

    #[test]
    fn windows_notify_stores_adjacent_id_halves_and_reuses_x3() {
        let check = |words: &[u32]| {
            let code: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            let mut image = Image::new(code.as_ptr() as usize, code.len());
            image.arm64 = true;
            windows_arm64_notify_args(&image, image.base, image.base + code.len())
        };
        let entry = [
            0x910483fd, 0x92800023, 0xd10023a8, 0xaa0003f3, 0xf80103a3, 0xb8100101, 0xd10013a8, 0xb8100102, 0x94000000,
        ];
        assert!(check(&entry));
        let mut fourth_arg = entry;
        fourth_arg.swap(1, 4);
        assert!(!check(&fourth_arg));
        let mut same_slot = entry;
        same_slot[6] = same_slot[2];
        assert!(!check(&same_slot));
    }

    #[test]
    fn locates_dismiss() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let basics = locate::basics(&image).unwrap();
            let (mouse_down, element_id, views, notify) = prepare_dismiss(&image, basics.into_any).unwrap();
            assert!(views[0] < views[1], "{variable}");
            let mut pins = Pins::open(&image, "gpui.dismiss");
            #[cfg(windows)]
            if image.arm64 && variable == "KITTYCORD_TEST_PE" {
                assert_eq!(
                    super::MENU_MOVEMENT.get(),
                    Some(&(mouse_down + 2 * size_of::<Vec<usize>>()))
                );
            }
            pins.pin("mouse_down_offset", Offset(mouse_down));
            pins.pin("element_id_offset", Offset(element_id));
            pins.address("app_notify", notify);
            pins.list("view_offsets", views.map(Offset));
        }
    }

    #[test]
    fn locates_overlay() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let basics = locate::basics(&image).unwrap();
            let (into_any, interactivity) = prepare_overlay(&image, basics.style_mut).unwrap();
            let controls = controls(&image, &basics).unwrap();
            controls.builders.raster.as_ref().unwrap();
            locate::asset_loader(&image).unwrap();
            let mut pins = Pins::open(&image, "gpui.overlay");
            pins.address("deferred_into_any", into_any);
            pins.pin("interactivity_offset", Offset(interactivity));
        }
    }

    #[test]
    fn locates_clipboard() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (read, text, item_drops, text_drops) = prepare_clipboard(&image).unwrap();
            let mut pins = Pins::open(&image, "gpui.clipboard");
            pins.address("read", read);
            pins.address("text", text);
            pins.addresses("item_drops", item_drops);
            pins.addresses("text_drops", text_drops);
        }
    }

    #[test]
    fn locates_controls() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let basics = locate::basics(&image).unwrap();
            let controls = controls(&image, &basics).unwrap();
            let mut pins = Pins::open(&image, "gpui.controls");
            pins.pin("switch_label_offset", Offset(controls.switch_label));
            pins.pin("switch_description_offset", Offset(controls.switch_description));
            pins.pin("button_scale_offset", Offset(controls.button_scale));
            pins.pin("button_wide_offset", controls.button_wide.map(Offset));
        }
    }

    #[test]
    fn locates_button_and_switch_fields() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let basics = locate::basics(&image).unwrap();
            let controls = controls(&image, &basics).unwrap();
            let builders = &controls.builders;
            let (icon, button_disabled) =
                prepare_button_fields(&image, builders.button_new, builders.button_size).unwrap();
            assert_ne!(builders.button_variant, button_disabled);
            let disabled = prepare_switch_disabled(&image, builders.switch_new, builders.switch_size).unwrap();
            let names = locate::icon_names(&image, "icons/Settings.svg").unwrap();
            let mut pins = Pins::open(&image, "gpui.fields");
            pins.pin("button_icon_offset", Offset(icon));
            pins.pin("button_disabled_offset", Offset(button_disabled));
            pins.pin("switch_disabled_offset", Offset(disabled));
            for (pin, path) in [
                ("icons.refresh", "icons/Refresh.svg"),
                ("icons.cloud_upload", "icons/CloudUpload.svg"),
                ("icons.cloud_download", "icons/CloudDownload.svg"),
                ("icons.trash", "icons/Trash.svg"),
                ("icons.skull", "icons/Skull.svg"),
                ("icons.checkmark_large_bold", "icons/CheckmarkLargeBold.svg"),
            ] {
                let id = names.iter().find(|(name, _)| name == path).unwrap().1;
                pins.pin(pin, Id(usize::from(id)));
            }
        }
    }
}
