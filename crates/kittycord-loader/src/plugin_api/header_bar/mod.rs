//! Live native Channel Header Bar (`equicord.ui.headerBar`) injection hook.
//!
//! Hooks Phoenix's channel header toolbar renderer (the `"tb-toolbar"` function
//! that references `"tb-pins"` or calls a function that does, no hex byte
//! patterns). When `header_bar` extensions with
//! `location: "channeltoolbar"` are registered, wraps the returned 32-byte `AnyElement` in
//! a horizontal `flex` row and prepends Phoenix's own toolbar buttons whose
//! clicks dispatch `equicord:extension-click`.

pub mod registry;
pub mod title_bar;

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::api::SharedString;
use crate::components::gpui::{self, Div, Gpui};
use crate::plugin_api::collapsible_menu;
use crate::plugin_api::extensions::ExtensionEntry;
use crate::plugin_api::header_bar::registry::{HeaderBarButton, Placement};
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Operand, Reg};

static HEADER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static FACTORIES_ASKED: Mutex<Option<Instant>> = Mutex::new(None);
const FACTORY_GAP: Duration = Duration::from_secs(1);
static TOOLBAR: OnceLock<Toolbar> = OnceLock::new();
static APP: AtomicUsize = AtomicUsize::new(0);
const POPOUT_WIDTH: f32 = 320.0;
const POPOUT_GAP: f32 = 8.0;

#[repr(C, align(16))]
struct Clickable([u8; 0x800]);

#[repr(C)]
struct Location {
    file: *const u8,
    len: usize,
    line: u32,
    col: u32,
}

// SAFETY: points at a static string.
unsafe impl Sync for Location {}

static LOCATION: Location = Location {
    file: "equicord".as_ptr(),
    len: 8,
    line: 1,
    col: 1,
};

const ARGUMENTS: usize = 7;

fn functions_referencing(image: &Image, needle: &[u8]) -> BTreeSet<usize> {
    image
        .find(needle)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect()
}

/// Locate Phoenix's channel header toolbar renderer via `"tb-toolbar"` and its own or a callee's `"tb-pins"`.
pub fn locate_header_bar_render(image: &Image) -> Result<usize, String> {
    let pins = functions_referencing(image, b"tb-pins");
    let toolbar = functions_referencing(image, b"tb-toolbar");
    let hits: Vec<usize> = toolbar
        .iter()
        .copied()
        .filter(|&target| {
            pins.contains(&target)
                || pins.iter().any(|&pin| {
                    image
                        .callers(pin)
                        .into_iter()
                        .any(|site| image.function_start(site) == Some(target))
                })
        })
        .collect();
    match hits[..] {
        [target] => Ok(target),
        _ => Err(format!(
            "header_bar renderer not unique ({} matches; pins={}, toolbar={})",
            hits.len(),
            pins.len(),
            toolbar.len()
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Toolbar {
    button: usize,
    click: usize,
    other_click: usize,
    size: usize,
    into_any: usize,
}

// A Clickable's on_click stores the vtable of the handler's `Rc<dyn Fn>` 8 bytes into its field and copies the
// Clickable out, with its size in the third argument.
fn on_click_field(image: &Image, target: usize) -> Option<(usize, usize)> {
    let (start, end) = image.function_bounds(target).filter(|&(start, _)| start == target)?;
    let code = ops::code(image, start, end);
    let mut fields = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size: 8, .. } = insn.op
            && mem.base.is_some_and(|base| base != Reg::SP)
            && mem.offset >= 8
            && let Value::Address(vtable) = state.operand(src)
            && image.read_uint(vtable + 8, 8).is_some_and(|size| size < 0x100)
            && image
                .read_uint(vtable + 16, 8)
                .is_some_and(|align| align.is_power_of_two() && align <= 16)
        {
            fields.push(mem.offset as usize - 8);
        }
        ControlFlow::Continue(())
    });
    fields.sort_unstable();
    fields.dedup();
    let [click] = fields[..] else {
        return None;
    };
    let third = flow::argument_registers(arguments::abi(image).ok()?)[2];
    let size = code
        .iter()
        .filter_map(|insn| match insn.op {
            Op::Immediate { dst, value } if dst == third && value as usize > click => Some(value as usize),
            _ => None,
        })
        .max()?;
    Some((click, size))
}

// The notification bell is drawn by discord-desktop-kit's toolbar button, which every header bar button shares.
// Its builder is the first call after the "tb-bell" id, the Clickable's `into_any` a later call that names the
// Clickable type, and the call between them that stores a vtable sets the click handler, empties the other one and
// copies the Clickable.
fn locate_toolbar(image: &Image) -> Result<Toolbar, String> {
    let into_any = functions_referencing(image, b"leyline::hosted::clickable::Clickable");
    let mut found: Vec<Toolbar> = image
        .find(b"tb-bell")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| {
            let (_, end) = image.function_bounds(site)?;
            let calls: Vec<usize> = image
                .branches(site, end, Callees::CODE_CALLS)
                .into_iter()
                .map(|(_, target)| target)
                .collect();
            let (&button, rest) = calls.split_first()?;
            let at = rest.iter().position(|target| into_any.contains(target))?;
            let (click, other_click, size) = rest[..at].iter().rev().find_map(|&target| {
                let (click, size) = on_click_field(image, target)?;
                let (start, end) = image.function_bounds(target)?;
                let code = ops::code(image, start, end);
                let mut cleared: Vec<usize> = code
                    .iter()
                    .filter_map(|insn| match insn.op {
                        Op::Store { src, mem, size: 8, .. }
                            if matches!(src, Operand::Imm(0) | Operand::Reg(Reg::ZERO))
                                && mem.base.is_some_and(|base| base != Reg::SP)
                                && (click.saturating_sub(0x40)..click).contains(&(mem.offset as usize)) =>
                        {
                            Some(mem.offset as usize)
                        }
                        _ => None,
                    })
                    .collect();
                cleared.sort_unstable();
                cleared.dedup();
                let [other_click] = cleared[..] else {
                    return None;
                };
                Some((click, other_click, size))
            })?;
            Some(Toolbar {
                button,
                click,
                other_click,
                size,
                into_any: rest[at],
            })
        })
        .collect();
    found.dedup();
    let [toolbar] = found[..] else {
        return Err(format!(
            "header bar toolbar button not unique ({} matches)",
            found.len()
        ));
    };
    if image.callers(toolbar.button).len() < 3 {
        return Err(format!("toolbar button {:#x} has too few callers", toolbar.button));
    }
    if toolbar.size > size_of::<Clickable>() || toolbar.click + 16 > toolbar.size {
        return Err(format!(
            "toolbar button Clickable of {:#x} bytes does not fit",
            toolbar.size
        ));
    }
    Ok(toolbar)
}

fn entry(image: &Image) -> Result<usize, String> {
    let target = locate_header_bar_render(image)?;
    if !image.arm64 {
        arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("renderer"))?;
    }
    Ok(target)
}

fn dispatch(event: &str, arg: &str) {
    let mut parts = arg.splitn(3, '\x1f');
    let (Some(slot), Some(owner), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
        return;
    };
    let ctx = crate::plugin_api::extensions::live_context();
    let mut payload = json!({
        "slot": slot,
        "owner": owner,
        "id": id,
    });
    if ctx.channel_id != 0 {
        payload["channelId"] = json!(ctx.channel_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = json!(ctx.guild_id.to_string());
    }
    if ctx.user_id != 0 {
        payload["userId"] = json!(ctx.user_id.to_string());
    }
    crate::bridge::dispatch_event(event, payload);
}

fn on_header_button_click(arg: &'static str) {
    dispatch("equicord:extension-click", arg);
}

fn on_header_button_right_click(arg: &'static str, _app: *mut core::ffi::c_void) {
    dispatch("equicord:extension-context", arg);
}

fn fallback(entry: &ExtensionEntry, reason: &str) {
    static LOGGED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let key = format!("{}/{}: {reason}", entry.owner, entry.id);
    if LOGGED.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
        crate::log(&format!("header_bar: {key}, drawn without Phoenix's button"));
    }
}

fn short_label(entry: &crate::plugin_api::extensions::ExtensionEntry, max_chars: usize) -> String {
    let raw = entry.meta["label"]
        .as_str()
        .or_else(|| entry.meta["text"].as_str())
        .or_else(|| entry.meta["tooltip"].as_str())
        .or_else(|| entry.meta["title"].as_str())
        .unwrap_or(&entry.id)
        .trim();
    if raw.is_empty() {
        entry.id.clone()
    } else if raw.chars().count() > max_chars {
        let mut s: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        raw.to_owned()
    }
}

enum Button {
    Js(ExtensionEntry),
    Native(&'static str, HeaderBarButton),
}

pub(crate) fn render(g: &Gpui, placement: Placement, row: impl FnOnce() -> Div) -> Option<Div> {
    let channel_toolbar = placement == Placement::ChannelToolbar;
    let entries = crate::plugin_api::extensions::visible_for_slot("header_bar");
    if entries.iter().any(|entry| entry.meta["render"] == true) {
        let mut asked = FACTORIES_ASKED.lock().unwrap_or_else(|e| e.into_inner());
        if asked.is_none_or(|at| at.elapsed() >= FACTORY_GAP) {
            *asked = Some(Instant::now());
            crate::bridge::dispatch_event("equicord:render-header-bar", json!({}));
        }
    }
    let mut buttons: Vec<(f64, Button)> = entries
        .into_iter()
        .filter(|entry| (entry.meta["location"].as_str() == Some("channeltoolbar")) == channel_toolbar)
        .filter(|entry| entry.meta["visible"] != false)
        .map(|entry| (entry.meta["priority"].as_f64().unwrap_or(0.0), Button::Js(entry)))
        .collect();
    buttons.extend(
        registry::buttons(placement)
            .into_iter()
            .map(|(id, priority, button)| (f64::from(priority), Button::Native(id, button))),
    );
    if buttons.is_empty() {
        return None;
    }
    buttons.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut row = row();
    for (_, button) in buttons {
        let entry = match button {
            Button::Native(id, button) => {
                row = g.header_bar_button(row, id, button, !channel_toolbar);
                continue;
            }
            Button::Js(entry) => entry,
        };
        if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
            let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
            let rendered = crate::components::settings::tabs::plugins::render_extension_node(
                g,
                "header_bar",
                owner,
                id,
                &entry.meta["node"],
            );
            row = g.child(row, rendered);
            continue;
        }
        let Ok(arg) = gpui::interned(&format!("header_bar\x1f{}\x1f{}", entry.owner, entry.id)) else {
            continue;
        };
        let icon = g.valid_icon(&entry.meta);
        let show_label = entry.meta["showLabel"].as_bool().unwrap_or(false);
        let disabled = entry.meta["disabled"].as_bool().unwrap_or(false);
        let picker = collapsible_menu::matches(&entry, collapsible_menu::TOOLBAR);
        let cell = if let (Some(icon_path), false) = (icon, show_label) {
            let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
            let (box_size, icon_size, radius) = if channel_toolbar {
                (32.0, 20.0, 6.0)
            } else {
                (20.0, 16.0, 0.0)
            };
            if disabled {
                fallback(&entry, "it is disabled");
                let [h, s, l, a] = color;
                let area = g.style(g.flex(g.div()), |style| {
                    style.px::<2>(style.layout.size, box_size);
                    style.flex_shrink(0.0);
                    style.put(style.layout.align_items, 4u8); // Center
                    style.put(style.layout.justify_content, 4u8); // Center
                });
                let dim = [h, s, l, a * 0.5];
                g.child(area, g.hover_icon(icon_path, icon_size, dim, dim))
            } else {
                let tooltip = if entry.meta.get("tooltip").is_some_and(serde_json::Value::is_null) {
                    String::new()
                } else {
                    short_label(&entry, 32)
                };
                let icon = Gpui::icon_id(icon_path);
                let native = if picker {
                    Err("it is the collapsible menu picker")
                } else if tooltip.is_empty() {
                    Err("its tooltip is empty")
                } else if icon.is_none() {
                    Err("its icon is not in Phoenix's icon set")
                } else if channel_toolbar {
                    let selected = entry.meta["selected"]
                        .as_bool()
                        .or_else(|| entry.meta["active"].as_bool())
                        .map_or(2, u32::from);
                    let app = APP.load(Ordering::Relaxed);
                    match TOOLBAR.get() {
                        None => Err("the toolbar button builder was not found"),
                        Some(_) if app == 0 => Err("the toolbar renderer gave no App"),
                        Some(toolbar) => Ok((
                            toolbar.button,
                            toolbar.click,
                            toolbar.other_click,
                            toolbar.into_any,
                            [selected, 0],
                            app,
                        )),
                    }
                } else {
                    let closure = title_bar::CLOSURE.load(Ordering::Relaxed);
                    match title_bar::BUTTON.get() {
                        None => Err("the title bar button builder was not found"),
                        Some(_) if closure == 0 => Err("the title bar gave no closure"),
                        Some(button) => {
                            // SAFETY: the help builder's closure holds references to its icon color option and to
                            // the App at these offsets, and the title bar keeps both alive while it builds.
                            let (own, app) = unsafe {
                                (
                                    ((closure + button.color) as *const *const [u32; 2]).read().read(),
                                    ((closure + button.app) as *const *const usize).read().read(),
                                )
                            };
                            let tinted = entry.meta["color"].as_str().is_some_and(|color| color != "default")
                                || entry.meta["active"] == true;
                            let [h, s, l, a] = color;
                            let tint = [
                                1,
                                crate::components::theme_engine::hsl_to_rgba_u32(h * 360.0, s, l, (a * 255.0) as u8),
                            ];
                            Ok((
                                button.build,
                                button.click,
                                button.click,
                                button.into_any,
                                if tinted { tint } else { own },
                                app,
                            ))
                        }
                    }
                };
                if let Err(reason) = native {
                    fallback(&entry, reason);
                }
                let button = if let (Ok((build, click, other_click, into_any, [first, second], app)), Some(icon)) =
                    (native, icon)
                {
                    let mut label = SharedString::owned(&tooltip);
                    let mut clickable = Clickable([0; 0x800]);
                    let mut any = [0u64; 4];
                    let out = clickable.0.as_mut_ptr();
                    // SAFETY: both builders take the id, the IconName, a moved label, two small values and the App,
                    // and write a Clickable that their locators checked fits the buffer. The toolbar's are whether
                    // it is selected (2 for a plain button) and a flag Phoenix's own buttons leave 0, the title
                    // bar's are its optional icon color. The click handler fields are Option<Rc<dyn Fn>>, ours has
                    // the same call shape as Phoenix's, and `into_any` moves the Clickable into the AnyElement.
                    unsafe {
                        #[cfg(not(target_arch = "aarch64"))]
                        {
                            let build: extern "C" fn(
                                *mut u8,
                                *const u8,
                                usize,
                                u16,
                                *mut SharedString,
                                u32,
                                u32,
                                usize,
                            ) = std::mem::transmute(build);
                            build(out, arg.as_ptr(), arg.len(), icon, &mut label, first, second, app);
                        }
                        #[cfg(target_arch = "aarch64")]
                        crate::utils::arm64::call_sret(
                            build,
                            out,
                            [
                                arg.as_ptr() as usize,
                                arg.len(),
                                usize::from(icon),
                                &mut label as *mut SharedString as usize,
                                first as usize,
                                second as usize,
                                app,
                                0,
                            ],
                        );
                        if out.add(click).cast::<usize>().read() == 0
                            && out.add(other_click).cast::<usize>().read() == 0
                        {
                            g.click_handler(out.add(click), arg, on_header_button_click);
                        }
                        #[cfg(not(target_arch = "aarch64"))]
                        {
                            let into_any: extern "C" fn(*mut u64, *mut u8, *const Location) =
                                std::mem::transmute(into_any);
                            into_any(any.as_mut_ptr(), out, &LOCATION);
                        }
                        #[cfg(target_arch = "aarch64")]
                        crate::utils::arm64::call_sret(
                            into_any,
                            any.as_mut_ptr().cast(),
                            [out as usize, &LOCATION as *const Location as usize, 0, 0, 0, 0, 0, 0],
                        );
                    }
                    g.push_any(g.flex(g.div()), any)
                } else {
                    g.slot_icon_button(
                        if picker { collapsible_menu::TOOLBAR } else { arg },
                        &tooltip,
                        icon_path,
                        box_size,
                        icon_size,
                        radius,
                        color,
                        hover,
                        bg,
                        if picker {
                            collapsible_menu::click
                        } else {
                            on_header_button_click
                        },
                    )
                };
                if picker {
                    collapsible_menu::attach(g, button, collapsible_menu::TOOLBAR, box_size)
                } else {
                    button
                }
            }
        } else {
            let label = &short_label(&entry, 18);
            let variant = Gpui::slot_button_variant(&entry.meta);
            if disabled {
                g.button_for_with(g.div(), arg, label, variant, 0, true, on_header_button_click)
            } else {
                g.button_for_icon(g.div(), arg, label, variant, 0, icon, on_header_button_click)
            }
        };
        let cell = if !disabled && entry.meta["contextMenu"].as_bool().unwrap_or(false) {
            g.attach_right_click(cell, arg, on_header_button_right_click)
        } else {
            cell
        };
        let height = if channel_toolbar { 32.0 } else { 20.0 };
        let cell = crate::plugin_api::button_menu::attach(
            g,
            cell,
            &entry,
            crate::plugin_api::button_menu::Placement::Below(height),
        );
        let cell = attach_popout(g, cell, &entry, height);
        let cell = if channel_toolbar { cell } else { g.block_mouse(cell) };
        row = g.child(row, cell);
    }
    Some(row)
}

/// Draws an entry's `popout` node in a panel under its button, so the button stays in the bar to close it.
fn attach_popout(g: &Gpui, cell: Div, entry: &ExtensionEntry, height: f32) -> Div {
    let Some(node) = entry.meta.get("popout").filter(|node| node.is_object()) else {
        return cell;
    };
    let panel = gpui::unzoomed(|| {
        let node = crate::components::settings::tabs::plugins::render_extension_node(
            g,
            "header_bar",
            &entry.owner,
            &entry.id,
            node,
        );
        g.child(g.menu_panel(POPOUT_WIDTH), node)
    });
    let layer = g.style(panel, |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, height + POPOUT_GAP);
        style.px::<1>(style.layout.inset + 8, 0.0);
    });
    g.deferred_overlay(cell, layer, None)
}

extern "C" fn eq_header_bar_post(out: *mut [u64; 4], ch_tag: u64, ch_id: u64, cx: *const usize) {
    // Capture the live active channel snowflake (`Option<ChannelId>::Some(ch_id)` -> tag == 1).
    if ch_tag == 1 {
        crate::plugin_api::extensions::record_active_channel(ch_id);
    }
    crate::plugin_api::chat_buttons::MAIN_CHANNEL.store(if ch_tag == 1 { ch_id } else { 0 }, Ordering::Relaxed);
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: the renderer's last argument is its `&mut Context`, which starts with the `&mut App`.
    APP.store(unsafe { cx.read() }, Ordering::Relaxed);
    // SAFETY: `out` holds the initialized 32-byte `AnyElement` written by the original renderer.
    let orig = unsafe { *out };
    if orig[0] == 0 {
        return;
    }
    let g = Gpui;
    let Some(row) = render(&g, Placement::ChannelToolbar, || {
        g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, 4.0);
            style.put(style.layout.align_items, 4u8); // Center
        })
    }) else {
        return;
    };
    let row = g.push_any(row, orig);
    // SAFETY: `orig` was moved into `row`; `into_any` writes the wrapped `AnyElement` into `out`.
    g.into_any(row, out.cast());
    APP.store(0, Ordering::Relaxed);
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_header_bar_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_header_bar_entry}",
    ".p2align 2",
    "{eq_header_bar_entry}:",
    "    stp x29, x30, [sp, #-48]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    stp x21, x22, [sp, #32]",
    "    mov x19, x8",
    "    mov x20, x1",
    "    mov x21, x2",
    "    mov x22, x5",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov x2, x21",
    "    mov x3, x22",
    "    bl {post}",
    "    ldp x21, x22, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #48",
    "    ret",
    tramp = sym HEADER_TRAMP,
    post = sym eq_header_bar_post,
    eq_header_bar_entry = sym eq_header_bar_entry,
);

#[cfg(target_arch = "x86_64")]
type Renderer = extern "C-unwind" fn(*mut [u64; 4], usize, u64, u64, usize, usize, usize) -> *mut [u64; 4];

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn detour(
    out: *mut [u64; 4],
    a: usize,
    ch_tag: u64,
    ch_id: u64,
    b: usize,
    c: usize,
    d: usize,
) -> *mut [u64; 4] {
    // SAFETY: set before the entry is patched.
    let original: Renderer = unsafe { std::mem::transmute(HEADER_TRAMP.load(Ordering::Acquire)) };
    original(out, a, ch_tag, ch_id, b, c, d);
    eq_header_bar_post(out, ch_tag, ch_id, d as *const usize);
    out
}

pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let target = match entry(image) {
        Ok(t) => t,
        Err(err) => return format!("header_bar: {err}"),
    };
    #[cfg(target_arch = "aarch64")]
    let detour = eq_header_bar_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = detour as *const () as usize;
    // SAFETY: `target` is Phoenix's channel header toolbar renderer, which writes an `AnyElement` to its sret
    // and takes no stack argument the detour does not forward. Both detours pass every argument through.
    let hook = match unsafe { Hook::install(target, detour, &HEADER_TRAMP) } {
        Ok(h) => h,
        Err(err) => return format!("header_bar: hook install failed at {target:#x}: {err}"),
    };
    std::mem::forget(hook);
    let toolbar = match locate_toolbar(image) {
        Ok(toolbar) => {
            let _ = TOOLBAR.set(toolbar);
            format!(", native buttons from {:#x}", toolbar.button - image.base)
        }
        Err(err) => format!(", {err}"),
    };
    format!(
        "header_bar: hooked channel header toolbar at {:#x}{toolbar}",
        target - image.base
    )
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    #[test]
    fn locates_header_bar_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = super::entry(&image).ok().map(|at| Address(at - image.base));
            let mut pins = Pins::open(&image, "header_bar");
            pins.pin("renderer", found);
            let toolbar = super::locate_toolbar(&image).expect("toolbar button");
            pins.address("toolbar_button", toolbar.button);
            pins.address("clickable_into_any", toolbar.into_any);
            pins.pin("on_click_offset", Offset(toolbar.click));
            pins.pin("other_click_offset", Offset(toolbar.other_click));
            pins.pin("clickable_size", Size(toolbar.size));
        }
    }
}
