// Phoenix threads each toolbar Div through its button builders.

#[cfg(all(windows, target_arch = "x86_64"))]
use core::ffi::c_void;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::components::gpui::{self, Div, Gpui};
use crate::plugin_api::header_bar::registry::Placement;
use crate::plugin_api::notifications::card;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

fn string_refs(image: &Image, label: &[u8]) -> impl Iterator<Item = usize> + use<> {
    image
        .find(label)
        .into_iter()
        .flat_map(|address| image.lea_refs(address))
        .collect::<Vec<_>>()
        .into_iter()
}

fn unique(mut values: Vec<usize>, name: &str) -> Result<usize, String> {
    values.sort_unstable();
    values.dedup();
    match values.as_slice() {
        [one] => Ok(*one),
        _ => Err(format!("{name}: {} candidates", values.len())),
    }
}

const ARGUMENTS: usize = 4;
#[cfg(all(windows, target_arch = "x86_64"))]
const SCOPE_ARGUMENTS: usize = 5;

static TITLE: AtomicUsize = AtomicUsize::new(0);
pub(super) static BUTTON: OnceLock<Button> = OnceLock::new();
pub(super) static CLOSURE: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(windows, target_arch = "x86_64"))]
static TITLE_SCOPE: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
type TitleScope = extern "C-unwind" fn(usize, usize, u32, *mut c_void, *const *mut c_void) -> usize;
#[cfg(target_arch = "x86_64")]
type Builder = extern "C-unwind" fn(*mut Div, *mut Div, usize, usize) -> *mut Div;

fn locate(image: &Image) -> Result<usize, String> {
    unique(
        string_refs(image, b"help-link")
            .filter_map(|site| image.function_start(site))
            .collect(),
        "title bar",
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Button {
    pub(super) build: usize,
    pub(super) click: usize,
    pub(super) size: usize,
    pub(super) into_any: usize,
    pub(super) color: usize,
    pub(super) app: usize,
}

// The help builder makes its button with the title bar's button builder, passing the "help" id, the icon, the label,
// an optional icon color and the App. The color and the App come through its closure, whose first field is the
// flag that hides the button. The next call sets the click handler and a later one turns the Clickable into an
// AnyElement.
pub(super) fn locate_button(image: &Image) -> Result<Button, String> {
    let help = locate(image)?;
    let (_, end) = image
        .function_bounds(help)
        .ok_or("title bar help builder has no bounds")?;
    let id = usize::from(!image.arm64);
    let closure = Holder::Argument(id as u8 + 1);
    let calls: BTreeMap<usize, usize> = image.branches(help, end, Callees::CODE_CALLS).into_iter().collect();
    let mut fields: Vec<i64> = Vec::new();
    let (build, site, color, app) = flow::walk(image, help, end, |insn, state| {
        if let Op::Load { mem, pair, size: 8, .. } = insn.op {
            for extra in [Some(0), pair.map(|_| 8)].into_iter().flatten() {
                if let Value::Loaded { from, offset, size: 8 } = state.load(mem, extra, 8)
                    && from == closure
                    && !fields.contains(&offset)
                {
                    fields.push(offset);
                }
            }
        }
        let (Op::Call(_), Some(&target)) = (insn.op, calls.get(&insn.at)) else {
            return ControlFlow::Continue(());
        };
        let held = |value: Value| match value {
            Value::Loaded {
                from: Holder::Loaded { from, offset },
                offset: 0,
                ..
            } if Holder::from(from) == closure => Some(offset),
            _ => None,
        };
        match (state.argument(id), state.argument(id + 1), state.argument(id + 2)) {
            (Value::Address(text), Value::Constant(4), Value::Constant(_)) if image.read(text, 4) == Some(b"help") => {
                match held(state.argument(id + 4)) {
                    Some(color) => ControlFlow::Break((target, insn.at, color, held(state.argument(id + 6)))),
                    None => ControlFlow::Continue(()),
                }
            }
            _ => ControlFlow::Continue(()),
        }
    })
    .ok_or("title bar button builder not found")?;
    let rest: Vec<i64> = fields.iter().skip(1).copied().filter(|&field| field != color).collect();
    let field = match app {
        Some(app) if fields.contains(&app) => app,
        Some(_) => return Err("title bar App argument does not come from the help closure".into()),
        None => match rest[..] {
            [field] => field,
            _ => return Err(format!("title bar help closure has {} App candidates", rest.len())),
        },
    };
    let calls: Vec<usize> = calls.range(site..).map(|(_, &target)| target).collect();
    let [first, setter, ..] = calls[..] else {
        return Err("title bar button has no click setter".into());
    };
    if first != build {
        return Err("title bar button builder call not first".into());
    }
    let (click, size) = super::on_click_field(image, setter).ok_or("title bar button click field not found")?;
    let into_any = super::functions_referencing(image, b"mana_gpui::components::clickable::Clickable");
    let into_any = calls[2..]
        .iter()
        .find_map(|&call| {
            image
                .callees(call, Callees::CODE_CALLS)
                .into_iter()
                .find(|callee| into_any.contains(callee))
        })
        .ok_or("title bar Clickable into_any not found")?;
    if size > size_of::<super::Clickable>() || click + 16 > size {
        return Err(format!("title bar Clickable of {size:#x} bytes does not fit"));
    }
    Ok(Button {
        build,
        click,
        size,
        into_any,
        color: color as usize,
        app: field as usize,
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn title_scope(image: &Image) -> Result<usize, String> {
    let builder = locate(image)?;
    let render = unique(
        image
            .call_refs(builder)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect(),
        "title bar render",
    )?;
    arguments::forwards(image, render, SCOPE_ARGUMENTS).map_err(|refusal| refusal.describe("title bar render"))?;
    Ok(render)
}

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C-unwind" fn scope(out: usize, view: usize, flags: u32, window: *mut c_void, cx: *const *mut c_void) -> usize {
    // SAFETY: the locator verified the title bar render's argument count, and its Context
    // starts with the App.
    let (original, app) = unsafe {
        (
            std::mem::transmute::<usize, TitleScope>(TITLE_SCOPE.load(Ordering::Acquire)),
            cx.read(),
        )
    };
    card::capture_title_view(window);
    gpui::with_window(app, window, || original(out, view, flags, window, cx))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn install_title_scope(image: &Image) -> String {
    let at = match title_scope(image) {
        Ok(at) => at,
        Err(error) => return format!("title bar native inputs: {error}"),
    };
    // SAFETY: title_scope checks the title bar render's arguments and scope forwards them.
    match unsafe { Hook::install(at, scope as *const () as usize, &TITLE_SCOPE) } {
        Ok(hook) => {
            std::mem::forget(hook);
            "title bar native inputs ready".into()
        }
        Err(error) => format!("title bar native inputs: {error}"),
    }
}

extern "C" fn title_post(out: *mut Div, closure: usize) {
    if !gpui::is_ready() {
        return;
    }
    CLOSURE.store(closure, Ordering::Relaxed);
    // SAFETY: the native builder initialized the Div at out, and render reads it only when it adds buttons.
    let row = super::render(&Gpui, Placement::HeaderBar, || unsafe { out.read() });
    CLOSURE.store(0, Ordering::Relaxed);
    if let Some(row) = row {
        // SAFETY: the caller owns the rebuilt Div through out.
        unsafe { out.write(row) };
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(layer) = gpui::overlay_metrics().and_then(|(window, view, metrics)| {
        gpui::render_with_app(gpui::render_app(), || {
            crate::plugin_api::overlay::render(window, view, metrics)
        })
    }) {
        // SAFETY: the builder owns the initialized Div through out.
        unsafe { out.write(Gpui.push_any(out.read(), layer)) };
    }
    for card in gpui::render_with_app(gpui::render_app(), card::overlay) {
        // SAFETY: the Div at out is moved through push_any and written back.
        unsafe { out.write(Gpui.push_any(out.read(), card)) };
    }
    gpui::render_with_app(gpui::render_app(), || {
        // SAFETY: the Div at out is moved through the menu and written back.
        unsafe { out.write(crate::plugin_api::badges::row::window_menu(out.read())) };
    });
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn title(out: *mut Div, row: *mut Div, state: usize, closure: usize) -> *mut Div {
    // SAFETY: the trampoline forwards the native Div builder's original arguments.
    let original: Builder = unsafe { std::mem::transmute(TITLE.load(Ordering::Acquire)) };
    original(out, row, state, closure);
    title_post(out, state);
    out
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_title_bar_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_title_bar_entry}",
    ".p2align 2",
    "{eq_title_bar_entry}:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    mov x19, x8",
    "    mov x20, x1",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    bl {post}",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    tramp = sym TITLE,
    post = sym title_post,
    eq_title_bar_entry = sym eq_title_bar_entry,
);

pub(crate) fn entry(image: &Image) -> Result<usize, String> {
    let at = locate(image)?;
    if !image.arm64 {
        arguments::forwards(image, at, ARGUMENTS).map_err(|refusal| refusal.describe("title bar"))?;
    }
    Ok(at)
}

pub fn install(image: &Image) -> String {
    let at = match entry(image) {
        Ok(at) => at,
        Err(error) => return error,
    };
    #[cfg(target_arch = "aarch64")]
    let detour = eq_title_bar_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = title as *const () as usize;
    // SAFETY: the anchor identifies the title builder, which writes a Div to its sret and reads
    // no stack argument. Both detours pass every argument through.
    match unsafe { Hook::install(at, detour, &TITLE) } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::plugin_api::notifications::CARDS.store(true, Ordering::Relaxed);
            let buttons = match locate_button(image) {
                Ok(button) => {
                    let _ = BUTTON.set(button);
                    format!(", native buttons from {:#x}", button.build - image.base)
                }
                Err(err) => format!(", {err}"),
            };
            #[cfg(all(windows, target_arch = "x86_64"))]
            return format!(
                "title bar: hooked at {:#x}{buttons}, {}",
                at - image.base,
                install_title_scope(image)
            );
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            format!("title bar: hooked at {:#x}{buttons}", at - image.base)
        }
        Err(error) => format!("title bar: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn locates_native_title_bar_input_context() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        let render = super::title_scope(&image).unwrap();
        Pins::open(&image, "title_bar_scope").pin("render", Some(Address(render - image.base)));
    }

    #[test]
    fn locates_the_title_bar_help_builder() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = super::locate(&image).ok();
            if let Some(at) = found
                && !image.arm64
            {
                assert_eq!(crate::utils::arguments::forwards(&image, at, super::ARGUMENTS), Ok(()));
            }
            let mut pins = Pins::open(&image, "title_bar");
            pins.pin("builder", found.map(|at| Address(at - image.base)));
            let button = super::locate_button(&image).expect("title bar button");
            pins.address("button", button.build);
            pins.address("clickable_into_any", button.into_any);
            pins.pin("on_click_offset", Offset(button.click));
            pins.pin("clickable_size", Size(button.size));
            pins.pin("closure_color_offset", Offset(button.color));
            pins.pin("closure_app_offset", Offset(button.app));
        }
    }
}
