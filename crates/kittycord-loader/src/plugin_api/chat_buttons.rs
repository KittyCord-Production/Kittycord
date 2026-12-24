//! Plugin buttons in the composer's native action row, before Phoenix's own.

use core::ffi::c_void;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use serde_json::json;

use crate::components::gpui::{self, Div, Gpui};
use crate::plugin_api::collapsible_menu;
use crate::plugin_api::extensions::{self, ExtensionEntry};
use crate::utils::arguments::{self, Abi};
use crate::utils::arm64::{self, Ins};
use crate::utils::image::Image;

static ACTIONS_HOVERED: AtomicBool = AtomicBool::new(false);
static ACTIONS_VIEW: AtomicU64 = AtomicU64::new(0);

fn reset_actions() {
    ACTIONS_HOVERED.store(false, Ordering::Relaxed);
    ACTIONS_VIEW.store(0, Ordering::Relaxed);
    #[cfg(all(windows, target_arch = "x86_64"))]
    gpui::surface_hooks::reset_composer_actions();
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn composer_state_changed() {
    let view = ACTIONS_VIEW.load(Ordering::Relaxed);
    if view != 0 {
        crate::plugin_api::notifications::run_on_app(move |app| Gpui::notify_view(app, view));
    }
}

pub const MENU_OWNER: &str = "ChatInputButtonAPI";

static APPEND: AtomicUsize = AtomicUsize::new(0);
static COMPOSER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static COMPOSER_CHANNEL: AtomicU64 = AtomicU64::new(0);
pub static MAIN_CHANNEL: AtomicU64 = AtomicU64::new(0);

fn on_chat_button_click(arg: &'static str) {
    dispatch_chat_button_event("equicord:extension-click", arg);
}

fn on_chat_button_right_click(arg: &'static str, _app: *mut c_void) {
    dispatch_chat_button_event("equicord:extension-context", arg);
}

fn on_chat_button_middle_click(arg: &'static str, _app: *mut c_void) {
    dispatch_chat_button_event("equicord:extension-aux", arg);
}

fn dispatch_chat_button_event(event: &str, arg: &str) {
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
    crate::plugin_api::extensions::add_click_modifiers(&mut payload);
    crate::bridge::dispatch_event(event, payload);
}

fn display_label(entry: &ExtensionEntry) -> String {
    let raw = entry.meta["label"]
        .as_str()
        .or_else(|| entry.meta["text"].as_str())
        .or_else(|| entry.meta["tooltip"].as_str())
        .or_else(|| entry.meta["title"].as_str())
        .unwrap_or(&entry.id)
        .trim();
    if raw.is_empty() {
        entry.id.clone()
    } else if raw.chars().count() > 24 {
        let mut s: String = raw.chars().take(23).collect();
        s.push('…');
        s
    } else {
        raw.to_owned()
    }
}

fn add_buttons(g: &Gpui, mut strip: Div, entries: &[ExtensionEntry]) -> Div {
    for entry in entries {
        if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
            let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
            let rendered = crate::components::settings::tabs::plugins::render_extension_node(
                g,
                "chat_button",
                owner,
                id,
                &entry.meta["node"],
            );
            strip = g.child(strip, rendered);
            continue;
        }
        let Ok(arg) = gpui::interned(&format!("chat_button\x1f{}\x1f{}", entry.owner, entry.id)) else {
            continue;
        };
        let icon = g.valid_icon(&entry.meta);
        let show_label = entry.meta["showLabel"].as_bool().unwrap_or(false);
        let disabled = entry.meta["disabled"].as_bool().unwrap_or(false);
        let picker = collapsible_menu::matches(entry, collapsible_menu::COMPOSER);
        let btn = if let (Some(icon_path), false) = (icon, show_label) {
            let tooltip: String = entry.meta["tooltip"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .map_or_else(|| display_label(entry), |text| text.chars().take(160).collect());
            let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
            if disabled {
                let glyph = g.hover_icon(icon_path, 20.0, color, color);
                let area = g.style(g.flex(g.div()), |style| {
                    style.px::<2>(style.layout.size, 32.0);
                    style.flex_shrink(0.0);
                    style.put(style.layout.align_items, 4u8);
                    style.put(style.layout.justify_content, 4u8);
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, 0.5f32);
                });
                strip = g.child(strip, g.child(area, glyph));
                continue;
            }
            let size = 32.0;
            let button = g.slot_icon_button(
                if picker { collapsible_menu::COMPOSER } else { arg },
                &tooltip,
                icon_path,
                size,
                20.0,
                4.0,
                color,
                hover,
                bg,
                if picker {
                    collapsible_menu::click
                } else {
                    on_chat_button_click
                },
            );
            if picker {
                collapsible_menu::attach(g, button, collapsible_menu::COMPOSER, size)
            } else {
                button
            }
        } else {
            let label = &display_label(entry);
            let variant = Gpui::slot_button_variant(&entry.meta);
            if disabled {
                strip = g.button_for_with(strip, arg, label, variant, 0, true, on_chat_button_click);
                continue;
            }
            g.button_for_icon(g.div(), arg, label, variant, 0, icon, on_chat_button_click)
        };
        let btn = if entry.meta["contextMenu"].as_bool().unwrap_or(false) {
            g.attach_right_click(btn, arg, on_chat_button_right_click)
        } else {
            btn
        };
        let btn = if entry.meta["auxClick"].as_bool().unwrap_or(false) {
            g.attach_middle_click(btn, arg, on_chat_button_middle_click)
        } else {
            btn
        };
        strip = g.child(strip, btn);
    }
    strip
}

fn actions_hover_changed(_: bool, app: *mut core::ffi::c_void) {
    let view = ACTIONS_VIEW.load(Ordering::Relaxed);
    if view == 0 {
        Gpui::notify_current_view(app);
    } else {
        Gpui::notify_view(app, view);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn update_action_hover(hovered: bool, app: *mut core::ffi::c_void) {
    if ACTIONS_HOVERED.swap(hovered, Ordering::Relaxed) != hovered {
        actions_hover_changed(hovered, app);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn remember_action_view(view: u64) {
    if view != 0 {
        ACTIONS_VIEW.store(view, Ordering::Relaxed);
    }
}

fn render_actions(g: &Gpui, row: Div, entries: &[ExtensionEntry]) -> Div {
    let Some(restore) = entries
        .iter()
        .find(|entry| collapsible_menu::matches(entry, collapsible_menu::COMPOSER))
    else {
        reset_actions();
        return add_buttons(g, row, entries);
    };
    let buttons = entries
        .iter()
        .filter(|entry| !collapsible_menu::matches(entry, collapsible_menu::COMPOSER))
        .cloned()
        .collect::<Vec<_>>();
    let row = add_buttons(g, row, &buttons);
    if restore.meta["collapseActions"].as_bool() == Some(false) {
        reset_actions();
        // Keep the picker anchored if its own Message Buttons option was just turned off.
        return if collapsible_menu::composer_open() {
            add_buttons(g, row, std::slice::from_ref(restore))
        } else {
            row
        };
    }
    let view = Gpui::active_render_view_id();
    if view != 0 && ACTIONS_VIEW.swap(view, Ordering::Relaxed) != view {
        ACTIONS_HOVERED.store(false, Ordering::Relaxed);
    }
    let wrapper = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.align_items, 4u8);
        style.px::<1>(style.layout.min_size + size_of::<u64>(), 24.0);
        style.flex_shrink(0.0);
    });
    #[cfg(all(windows, target_arch = "x86_64"))]
    let wrapper = if gpui::surface_hooks::track_composer_hover(&wrapper) {
        wrapper
    } else {
        g.attach_hover_state(wrapper, &ACTIONS_HOVERED, actions_hover_changed)
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let wrapper = g.attach_hover_state(wrapper, &ACTIONS_HOVERED, actions_hover_changed);
    let expanded = ACTIONS_HOVERED.load(Ordering::Relaxed);
    #[cfg(all(windows, target_arch = "x86_64"))]
    let expanded = expanded || gpui::composer_controls_pinned();
    #[cfg(all(windows, target_arch = "x86_64"))]
    let motion = gpui::surface_hooks::sample_composer_actions(&row, expanded);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let motion: Option<(f32, Option<f32>)> = None;
    let row = if let Some((progress, width)) = motion {
        // Measure the uncompressed native row even when its parent clip is shut.
        let row = g.style(row, |style| style.flex_shrink(0.0));
        let clip = g.style(g.flex(g.div()), |style| {
            style.flex_shrink(0.0);
            style.put(style.layout.justify_content, 3u8); // GPUI FlexEnd
            if progress < 1.0 {
                let width = width.unwrap_or(0.0) * progress.clamp(0.0, 1.0);
                for field in [style.layout.size, style.layout.min_size, style.layout.max_size] {
                    style.px::<1>(field, width);
                }
                style.put(style.layout.overflow, [2u8; 2]);
                style.put(style.layout.opacity, 1u32);
                style.put(style.layout.opacity + 4, progress.clamp(0.0, 1.0));
            }
        });
        g.child(clip, row)
    } else if expanded {
        row
    } else {
        g.style(row, |style| {
            style.px::<1>(style.layout.size, 0.0);
            style.px::<1>(style.layout.min_size, 0.0);
            style.px::<1>(style.layout.max_size, 0.0);
            style.put(style.layout.overflow, [2u8; 2]);
        })
    };
    let wrapper = g.child(wrapper, row);
    add_buttons(g, wrapper, std::slice::from_ref(restore))
}

fn composer_entries() -> Vec<ExtensionEntry> {
    let main_channel = MAIN_CHANNEL.load(Ordering::Relaxed);
    let main = main_channel == 0 || COMPOSER_CHANNEL.load(Ordering::Relaxed) == main_channel;
    extensions::visible_for_slot("chat_button")
        .into_iter()
        .filter(|entry| main || entry.meta["chat"].as_str() != Some("main"))
        .collect()
}

fn split_wrappers(entries: Vec<ExtensionEntry>, disabled: bool) -> (Option<Vec<ExtensionEntry>>, Vec<ExtensionEntry>) {
    let (mut wrappers, buttons): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|entry| entry.meta["chatBarButtonWrapper"]["open"].is_boolean());
    if disabled
        && buttons
            .iter()
            .all(|entry| entry.meta["disabled"] == true && !entry.meta["node"].is_object())
    {
        wrappers.retain(|entry| entry.meta["chatBarButtonWrapper"]["hideWhenDisabled"] != true);
    }
    wrappers.sort_by(|a, b| {
        let priority = |entry: &ExtensionEntry| entry.meta["chatBarButtonWrapper"]["priority"].as_f64().unwrap_or(0.0);
        priority(a).total_cmp(&priority(b))
    });
    if let Some(index) = wrappers
        .iter()
        .rposition(|entry| entry.meta["chatBarButtonWrapper"]["open"] == false)
    {
        wrappers.drain(..index);
        return (None, wrappers);
    }
    (Some(buttons), wrappers)
}

pub fn sync_menu() {
    if APPEND.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut owners: Vec<(String, bool)> = Vec::new();
    for entry in extensions::all_entries()
        .into_iter()
        .filter(|e| e.slot == "chat_button")
    {
        match owners.iter_mut().find(|(owner, _)| *owner == entry.owner) {
            Some((_, shown)) => *shown |= !entry.hidden,
            None => owners.push((entry.owner, !entry.hidden)),
        }
    }
    if owners.is_empty() {
        extensions::unregister(MENU_OWNER, "context_menu", "textarea-context", "vc-chat-buttons");
        return;
    }
    let children: Vec<_> = owners
        .into_iter()
        .map(|(owner, shown)| json!({ "id": owner, "label": owner, "checked": shown }))
        .collect();
    let meta = json!({ "label": "Kittycord Buttons", "before": "Send Message Button", "children": children });
    if let Err(err) = extensions::register(MENU_OWNER, "context_menu", "textarea-context", "vc-chat-buttons", meta) {
        crate::log(&format!("chat_bar: {err}"));
    }
}

pub fn toggle(owner: &str) {
    let entries: Vec<_> = extensions::all_entries()
        .into_iter()
        .filter(|e| e.slot == "chat_button" && e.owner == owner)
        .collect();
    let hide = entries.iter().any(|e| !e.hidden);
    for entry in entries {
        extensions::set_hidden("chat_button", owner, &entry.id, hide);
    }
}

mod native {
    use super::{Abi, Image, Ins, Row, arguments, arm64_code};
    use crate::components::gpui::locate;
    use crate::utils::image::{Callees, Slots};
    use iced_x86::{Code, Decoder, DecoderOptions, Mnemonic, Register};

    pub(super) struct Actions {
        pub(super) send: usize,
        pub(super) disabled: usize,
        pub(super) divider: (usize, usize),
    }

    pub(super) fn locate(image: &Image, row: &Row) -> Result<Actions, String> {
        let decode = |start: usize, end: usize| {
            let bytes = image.read(start, end - start)?;
            Some(
                Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
        };
        let abi = arguments::abi(image).map_err(|err| err.describe("Send renderer"))?;
        let state = if abi == Abi::Win64 { Register::R8 } else { Register::RDX };
        let mut renderers = image
            .find(b"Send Message")
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_bounds(site))
            .filter_map(|(start, end)| {
                if image.arm64 {
                    let code = arm64_code(image, start, end)?;
                    let out = code.iter().take(20).find_map(|&(_, _, ins)| match ins {
                        Ins::MovReg { rd, rm: 8 } => Some(rd),
                        _ => None,
                    })?;
                    if !code.iter().any(
                        |&(_, _, ins)| matches!(ins, Ins::Store { rt: 31, rn, offset: 0, size: 8, .. } if rn == out),
                    ) {
                        return None;
                    }
                    return code.iter().take(20).find_map(|&(_, _, load)| {
                        let Ins::Load {
                            rt: flag,
                            rn: 1,
                            offset,
                            size: 1,
                            ..
                        } = load
                        else {
                            return None;
                        };
                        let eor_one = 0x5200_0000 | (flag as u32) << 5;
                        let (index, &(_, word, _)) = code
                            .iter()
                            .enumerate()
                            .find(|&(_, &(_, word, _))| word & 0xffff_ffe0 == eor_one)?;
                        let enabled = (word & 31) as u8;
                        let store = code.iter().enumerate().skip(index + 1).find_map(|(j, &(_, _, ins))| {
                            let Ins::Store {
                                rt,
                                rn,
                                offset,
                                size: 1,
                                ..
                            } = ins
                            else {
                                return None;
                            };
                            let argument = code[j.saturating_sub(6)..].iter().take(12).any(|&(_, _, arg)| {
                                matches!(arg, Ins::Add { rd: 1, rn: base, imm, .. } if base == rn && imm == offset)
                            });
                            (rt == enabled && argument).then_some(j)
                        })?;
                        let click = code[store + 1..].iter().take(6).find_map(|&(_, _, ins)| match ins {
                            Ins::Bl(t) => Some(t),
                            _ => None,
                        })?;
                        let handler = arm64_code(image, click, click + 0x200)?;
                        let (gate, skip) = handler.windows(2).find_map(|ops| {
                            let Ins::Load {
                                rn: 1,
                                rt,
                                size: 1,
                                offset: 0,
                                ..
                            } = ops[0].2
                            else {
                                return None;
                            };
                            let Ins::Tbz {
                                rt: test,
                                bit: 0,
                                nonzero: false,
                                target,
                            } = ops[1].2
                            else {
                                return None;
                            };
                            (test == rt).then_some((ops[1].0, target))
                        })?;
                        let installs = handler.iter().any(|&(at, _, ins)| {
                            at > gate
                                && at < skip
                                && matches!(
                                    ins,
                                    Ins::Store {
                                        offset: 0x2f8,
                                        size: 8,
                                        ..
                                    }
                                )
                        });
                        installs.then_some((start, usize::try_from(offset).ok()?))
                    });
                }
                let code = decode(start, end)?;
                let (at, load) = code.iter().take(24).enumerate().find(|(_, i)| {
                    i.code() == Code::Mov_r8_rm8 && i.memory_base() == state && i.memory_index() == Register::None
                })?;
                let mut flag = load.op0_register();
                let spill = code.get(at + 1)?;
                if spill.code() == Code::Mov_rm8_r8
                    && spill.memory_base() == Register::RBP
                    && spill.op1_register() == flag
                {
                    let reload = code[at + 2..].iter().find(|i| {
                        i.memory_base() == Register::RBP && i.memory_displacement64() == spill.memory_displacement64()
                    })?;
                    if reload.code() != Code::Mov_r8_rm8 {
                        return None;
                    }
                    flag = reload.op0_register();
                }
                let (index, pair) = code.windows(2).enumerate().find(|(_, pair)| {
                    pair[0].mnemonic() == Mnemonic::Mov
                        && pair[0].op0_register() != Register::None
                        && pair[0].op1_register().full_register() == flag.full_register()
                        && pair[1].code() == Code::Xor_rm8_imm8
                        && pair[1].op0_register().full_register() == pair[0].op0_register().full_register()
                        && pair[1].immediate8() == 1
                })?;
                let enabled = pair[1].op0_register();
                let mut tail = code[index + 2..].iter();
                tail.find(|i| i.code() == Code::Mov_rm8_r8 && i.memory_base() == state && i.op1_register() == enabled)?;
                let click = tail.find(|i| i.mnemonic() == Mnemonic::Call)?;
                let (a, b) = image.function_bounds(image.branch_target(click, Slots::InCode)?)?;
                let handler = decode(a, b)?;
                let gate = handler.windows(2).find(|ops| {
                    ops[0].code() == Code::Cmp_rm8_imm8
                        && ops[0].memory_base() == state
                        && ops[0].immediate8() == 0
                        && ops[1].mnemonic() == Mnemonic::Je
                })?;
                let installs = handler.iter().any(|i| {
                    i.ip() > gate[1].ip()
                        && i.ip() < gate[1].near_branch_target()
                        && i.code() == Code::Mov_rm64_r64
                        && i.memory_displacement64() == 0x2f8
                });
                installs.then_some((start, load.memory_displacement64() as usize))
            });
        let (send, disabled) = renderers
            .next()
            .filter(|_| renderers.next().is_none())
            .ok_or("Send click guard not unique")?;
        arguments::forwards(image, send, if image.arm64 { 4 } else { 5 })
            .map_err(|err| err.describe("Send renderer"))?;
        let (_, calls) = locate::settings_row_calls(image)?;
        let mut child = *calls.last().ok_or("Settings row builders missing")?;
        if image.arm64
            && let Some(code) = arm64_code(image, child, child + 12)
            && let [(_, _, first), (_, _, second), (_, _, third)] = code[..]
            && let Some(dest) = super::arm64::veneer(first, second, third)
        {
            child = dest;
        }
        let conversion = locate::direct_calls(image, child, 0x80, true)?;
        let [into_any, _, ..] = conversion[..] else {
            return Err("native Div child storage missing".to_owned());
        };
        let mut dividers =
            image
                .branches(row.render, row.site, Callees::CALLS)
                .into_iter()
                .filter(|&(site, target)| {
                    if image.arm64 {
                        let Some(code) = arm64_code(image, site, site + 60) else {
                            return false;
                        };
                        return matches!(code[0].2, Ins::Bl(t) if t == target)
                            && code.iter().any(|&(_, word, _)| super::arm64_element_stride(word))
                            && (target == into_any
                                || image
                                    .read_uint(target, 4)
                                    .is_some_and(|w| super::arm64::decode(w as u32, target) == Ins::B(into_any)));
                    }
                    let Some(code) = decode(site, site + 96) else {
                        return false;
                    };
                    code[0].mnemonic() == Mnemonic::Call
                        && code
                            .iter()
                            .skip(1)
                            .take(14)
                            .any(|op| op.mnemonic() == Mnemonic::Shl && op.immediate8() == 5)
                        && (target == into_any
                            || decode(target, target + 16).is_some_and(|jump| {
                                jump.iter()
                                    .take(4)
                                    .find(|op| !matches!(op.mnemonic(), Mnemonic::Push | Mnemonic::Mov | Mnemonic::Pop))
                                    .is_some_and(|op| {
                                        op.mnemonic() == Mnemonic::Jmp
                                            && image.branch_target(op, Slots::InCode) == Some(into_any)
                                    })
                            }))
                });
        let divider = dividers
            .next()
            .filter(|_| dividers.next().is_none())
            .ok_or("composer divider not unique")?;
        Ok(Actions {
            send,
            disabled,
            divider,
        })
    }

    pub(super) use hooks::{ELEMENTS, install};

    mod hooks {
        use super::{Image, Row, locate};
        use crate::components::gpui::Div;
        use crate::utils::hook::{Hook, replace_direct_call};
        use std::cell::Cell;
        use std::sync::atomic::{AtomicUsize, Ordering};

        thread_local! {
            pub(crate) static ELEMENTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        }
        static SEND: AtomicUsize = AtomicUsize::new(0);
        static DISABLED: AtomicUsize = AtomicUsize::new(0);
        static DIVIDER: AtomicUsize = AtomicUsize::new(0);

        #[repr(C)]
        struct Element(usize, [std::mem::MaybeUninit<usize>; 3]);

        type SendButton = unsafe extern "C-unwind" fn(usize, *const u8, usize, usize) -> Element;
        unsafe extern "C-unwind" fn send(pane: usize, state: *const u8, window: usize, cx: usize) -> Element {
            // SAFETY: The renderer gates its click handler on the inverse of this state byte.
            let disabled = unsafe { *state.add(DISABLED.load(Ordering::Relaxed)) } == 1;
            // SAFETY: The 32-byte return uses an indirect output slot, in x8 on arm64.
            let result = unsafe {
                let original: SendButton = std::mem::transmute(SEND.load(Ordering::Acquire));
                original(pane, state, window, cx)
            };
            ELEMENTS.set((if disabled { result.0 } else { 0 }, 0));
            result
        }

        type IntoAny = unsafe extern "C-unwind" fn(*mut Div) -> Element;
        unsafe extern "C-unwind" fn divider(div: *mut Div) -> Element {
            // SAFETY: The call targets Div::into_any and initializes the element before we record its pointer.
            unsafe {
                let original: IntoAny = std::mem::transmute(DIVIDER.load(Ordering::Acquire));
                let result = original(div);
                ELEMENTS.set((ELEMENTS.get().0, result.0));
                result
            }
        }

        pub(crate) fn install(image: &Image, row: &Row) -> Result<(), String> {
            let actions = locate(image, row)?;
            DISABLED.store(actions.disabled, Ordering::Relaxed);
            // SAFETY: The composer calls the Send renderer with an output slot and four inputs.
            let hook = unsafe { Hook::install(actions.send, send as *const () as usize, &SEND) }?;
            let (site, target) = actions.divider;
            if let Err(err) = replace_direct_call(image, site, target, divider as *const () as usize, || {
                DIVIDER.store(target, Ordering::Release);
                Ok(())
            }) {
                // SAFETY: We installed the Send hook above and no other patch touched its entry.
                if !unsafe { hook.remove() } {
                    return Err(format!("{err}, Send hook left installed"));
                }
                return Err(err);
            }
            std::mem::forget(hook);
            Ok(())
        }
    }

    pub(super) fn only_disabled_send((send, divider): (usize, usize), ids: impl Iterator<Item = usize>) -> bool {
        send != 0 && ids.eq([divider, send].into_iter().filter(|id| *id != 0))
    }

    #[test]
    fn a_disabled_send_may_have_a_divider_but_no_other_actions() {
        assert!(only_disabled_send((7, 0), [7].into_iter()));
        assert!(only_disabled_send((7, 9), [9, 7].into_iter()));
        assert!(!only_disabled_send((0, 0), [7].into_iter()));
        assert!(!only_disabled_send((7, 0), [8].into_iter()));
        assert!(!only_disabled_send((7, 0), [8, 7].into_iter()));
        assert!(!only_disabled_send((7, 9), [8, 7].into_iter()));
        assert!(!only_disabled_send((7, 9), [8, 9, 7].into_iter()));
    }
}

struct Row {
    render: usize,
    caller: usize,
    site: usize,
    append: usize,
    children: Option<SendChildren>,
}

#[cfg_attr(not(any(test, all(target_os = "linux", target_arch = "aarch64"))), allow(dead_code))]
#[derive(Clone, Copy)]
struct SendChildren {
    field: usize,
    send: usize,
    divider: usize,
}

#[cfg(any(test, all(target_os = "linux", target_arch = "aarch64")))]
impl SendChildren {
    fn only_send(self, ids: impl ExactSizeIterator<Item = usize>) -> bool {
        let divider = if ids.len() == 2 { self.divider } else { 0 };
        native::only_disabled_send((self.send, divider), ids)
    }
}

#[test]
fn send_row_rejects_unrecognized_children() {
    let layout = SendChildren {
        field: 64,
        send: 7,
        divider: 9,
    };
    assert!(layout.only_send([7].into_iter()));
    assert!(layout.only_send([9, 7].into_iter()));
    assert!(!layout.only_send([9].into_iter()));
    assert!(!layout.only_send([8, 7].into_iter()));
    assert!(!layout.only_send([7, 9].into_iter()));
    assert!(!layout.only_send([8, 9, 7].into_iter()));
}

fn element_vtable(image: &Image, convert: usize) -> Option<usize> {
    let (_, end) = image.function_bounds(convert)?;
    let code = arm64_code(image, convert, end)?;
    let out = code.iter().take(16).find_map(|op| match op.2 {
        Ins::MovReg { rd, rm: 8 } => Some(rd),
        _ => None,
    })?;
    let mut tables = code.windows(4).filter_map(|ops| {
        let Ins::Adrp { rd, page } = ops[1].2 else { return None };
        let Ins::Add { rd: table, rn, imm, .. } = ops[2].2 else {
            return None;
        };
        (rd == rn
            && matches!(ops[0].2, Ins::StorePair { rn, offset: 0, size: 8, .. } if rn == out)
            && matches!(ops[3].2, Ins::StorePair { rn, rt, offset: 16, size: 8, .. } if rn == out && rt == table))
        .then_some(page + imm as usize)
    });
    tables.next().filter(|_| tables.next().is_none())
}

fn action_row(image: &Image) -> Result<Row, String> {
    let refs = |marker| {
        image
            .find(marker)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect::<BTreeSet<_>>()
    };
    let field = refs(b"composer-field");
    let area = refs(b"composer-area");
    let mut renderers = refs(b"composer-send-fg")
        .into_iter()
        .filter_map(|site| image.function_bounds(site).map(|(start, end)| (start, end, site)))
        .filter_map(|(start, end, send)| {
            let field = *field.range(send..end).next()?;
            let area = *area.range(field..end).next()?;
            Some((start, end, send, field, area))
        });
    let (render, end, send, field, area) = renderers
        .next()
        .filter(|_| renderers.next().is_none())
        .ok_or("composer render with send, field and area IDs unavailable")?;
    let abi = arguments::abi(image).map_err(|err| err.describe("composer render"))?;
    let mut children = None;
    let (site, append) = match abi {
        Abi::Arm64 if image.read(image.base, 4) == Some(b"\x7fELF") => {
            use gpui::surface_layers;
            let basics = gpui::locate::basics(image)?;
            let offset = surface_layers::children_field(image, &basics)?;
            let mut builders = refs(b"Send Message").into_iter().filter_map(|marker| {
                let (start, end) = image.function_bounds(marker)?;
                let site = image.only_caller(start)?;
                let wrapper = image.function_start(site)?;
                let caller = image.only_caller(wrapper)?;
                if !(field..area).contains(&caller) || arm64_code(image, site, site + 4)?[0].2 != Ins::Bl(start) {
                    return None;
                }
                let code = arm64_code(image, start, end)?;
                let normal = &code[..code.iter().position(|op| op.2 == Ins::Ret)?];
                let [.., (_, _, Ins::Bl(add)), _, _, _] = normal else {
                    return None;
                };
                let (_, add_end) = image.function_bounds(*add)?;
                let calls = image.calls_in(*add, add_end);
                let [_, (_, convert), (_, push), ..] = calls[..] else {
                    return None;
                };
                if !surface_layers::returns_div(image, *add, add_end)
                    || !surface_layers::appends_element(image, push, &basics)
                    || normal.iter().filter(|op| op.2 == Ins::Bl(basics.div_child)).count() != 1
                {
                    return None;
                }
                let send = element_vtable(image, convert)?;
                let divider = element_vtable(image, basics.into_any)?;
                if send == divider {
                    return None;
                }
                let gate = normal.windows(2).find_map(|ops| {
                    let Ins::Bl(load) = ops[0].2 else { return None };
                    let Ins::Tbz {
                        rt,
                        bit: 0,
                        nonzero: false,
                        target,
                    } = ops[1].2
                    else {
                        return None;
                    };
                    let body = arm64_code(image, load, load + 20)?;
                    matches!(body[..], [
                        (_, _, Ins::Load { rn: 1, rt: ptr, offset: 0, size: 8, .. }),
                        (_, _, Ins::MovReg { rm: 0, .. }),
                        (_, _, Ins::MovReg { rm: 8, .. }),
                        (_, _, Ins::Load { rn, rt: flag, offset: 0, size: 1, .. }),
                        (_, _, Ins::Ret)
                    ] if rn == ptr && flag == rt)
                    .then_some(target)
                })?;
                let Ins::Bl(copy) = normal.iter().find(|op| op.0 == gate)?.2 else {
                    return None;
                };
                let copy = arm64_code(image, copy, copy + 16)?;
                if !matches!(copy[..], [(_, _, Ins::MovReg { rd: 0, .. }), (_, _, Ins::MovReg { rd: 1, .. }),
                    (_, _, Ins::Mov { rd: 2, imm }), (_, _, Ins::Ret)] if imm == size_of::<Div>() as u64)
                {
                    return None;
                }
                let flag = normal.iter().find_map(|op| match op.2 {
                    Ins::LoadPair {
                        rn: 1,
                        offset: 8,
                        rt2,
                        size: 8,
                        ..
                    } => Some(rt2),
                    _ => None,
                })?;
                let disabled = normal.iter().find_map(|op| match op.2 {
                    Ins::Load {
                        rn,
                        rt,
                        offset: 0,
                        size: 1,
                        ..
                    } if rn == flag => Some(rt),
                    _ => None,
                })?;
                let inverse = 0x5200_0001 | (disabled as u32) << 5;
                let click = normal.windows(3).find_map(|ops| match ops[2].2 {
                    Ins::Bl(target) if ops[0].1 == inverse => Some(target),
                    _ => None,
                })?;
                let shim = arm64_code(image, click, click + 20)?;
                let [.., (_, _, Ins::Bl(pack)), (_, _, Ins::Bl(handler))] = shim[..] else {
                    return None;
                };
                let byte = arm64_code(image, pack, pack + 12)?;
                if !matches!(byte[..], [
                    (_, _, Ins::Store { rt: 1, rn: base, offset, size: 1, .. }),
                    (_, _, Ins::Add { rd: 1, rn, imm, .. }),
                    (_, _, Ins::Ret)
                ] if base == rn && offset == imm)
                {
                    return None;
                }
                let handler = arm64_code(image, handler, handler + 28)?;
                let [
                    ..,
                    (_, _, Ins::Bl(read)),
                    (
                        at,
                        _,
                        Ins::Tbz {
                            rt,
                            bit: 0,
                            nonzero: false,
                            target,
                        },
                    ),
                ] = handler[..]
                else {
                    return None;
                };
                let load = arm64_code(image, read, read + 4)?[0].2;
                if !matches!(load, Ins::Load { rn: 1, rt: test, size: 1, offset: 0, .. } if rt == test)
                    || !(at..at + 0x200).contains(&target)
                    || !arm64_code(image, at, target)?
                        .iter()
                        .any(|op| matches!(op.2, Ins::Add { rd: 0, imm: 0x2e8, .. }))
                    || !normal
                        .iter()
                        .rev()
                        .take(5)
                        .any(|op| matches!(op.2, Ins::Store { rt, size: 1, .. } if rt == disabled))
                {
                    return None;
                }
                Some((
                    site,
                    start,
                    SendChildren {
                        field: offset,
                        send,
                        divider,
                    },
                ))
            });
            let (site, start, layout) = builders
                .next()
                .filter(|_| builders.next().is_none())
                .ok_or("composer Send Div builder not unique")?;
            children = Some(layout);
            (site, start)
        }
        Abi::Arm64 => arm64_append(image, render, end, send..field, field..area)?,
        Abi::Win64 | Abi::SysV => x86_append(image, abi, render, end, send..field, field..area)?,
    };
    let caller = image
        .only_caller(render)
        .and_then(|site| image.function_start(site))
        .ok_or("composer render caller not unique")?;
    if !matches!(abi, Abi::Arm64) {
        arguments::forwards(image, caller, 6).map_err(|err| err.describe("composer render caller"))?;
    }
    Ok(Row {
        render,
        caller,
        site,
        append,
        children,
    })
}

fn x86_append(
    image: &Image,
    abi: Abi,
    render: usize,
    end: usize,
    filled: std::ops::Range<usize>,
    calls: std::ops::Range<usize>,
) -> Result<(usize, usize), String> {
    use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

    let (list_arg, size_arg) = match abi {
        Abi::Win64 => (Register::R8, Register::R8D),
        _ => (Register::RDX, Register::EDX),
    };
    let decode = |start, end| {
        image.read(start, end - start).map(|bytes| {
            Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
                .into_iter()
                .collect::<Vec<_>>()
        })
    };
    let code = decode(render, end).ok_or("composer code unavailable")?;
    let frame = |ins: &Instruction| {
        matches!(ins.memory_base(), Register::RBP | Register::RSP) && ins.memory_index() == Register::None
    };
    let stride = |ins: &Instruction| {
        ins.mnemonic() == Mnemonic::Shl && ins.op1_kind() == OpKind::Immediate8 && ins.immediate8() == 5
    };
    let mut candidates = code.iter().enumerate().filter_map(|(index, call)| {
        let site = call.ip() as usize;
        if !calls.contains(&site) {
            return None;
        }
        let target = match call.code() {
            Code::Call_rel32_64 => call.near_branch_target() as usize,
            Code::Call_rm64 if call.memory_base() == Register::RIP => {
                image.read_uint(call.memory_displacement64() as usize, 8)?
            }
            _ => return None,
        };
        // The call's third argument points at a frame copy of the stock action list's Vec<AnyElement> header.
        let window = &code[index.checked_sub(12)?..index];
        let header = window
            .iter()
            .rev()
            .find(|ins| ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == list_arg)?;
        let at = window.iter().position(|store| {
            store.code() == Code::Mov_rm64_r64 && store.memory_base() == list_arg && store.memory_displacement64() == 16
        })?;
        let len = window[..at]
            .iter()
            .rev()
            .find(|load| load.code() == Code::Mov_r64_rm64 && load.op0_register() == window[at].op1_register())?;
        if !frame(header) || !frame(len) {
            return None;
        }
        let list = len.memory_displacement64().wrapping_sub(16);
        // The renderer fills that list with 32-byte erased children after the send control.
        let seeded = code.iter().enumerate().any(|(i, load)| {
            filled.contains(&(load.ip() as usize))
                && load.code() == Code::Mov_r64_rm64
                && frame(load)
                && load.memory_displacement64() == list.wrapping_add(8)
                && code[i + 1..].iter().take(5).any(stride)
        });
        if !seeded {
            return None;
        }
        let (start, end) = image.function_bounds(target)?;
        if start != target {
            return None;
        }
        let body = decode(start, end)?;
        // Native append walks the vector in AnyElement strides and moves a full Div to the output.
        let consumes_vec = body.windows(4).any(|ops| {
            let [capacity, pointer, len, shift] = ops else {
                return false;
            };
            [capacity, pointer, len].iter().zip([0, 8, 16]).all(|(load, offset)| {
                load.code() == Code::Mov_r64_rm64
                    && load.memory_base() == list_arg
                    && load.memory_displacement64() == offset
            }) && stride(shift)
                && shift.op0_register() == len.op0_register()
        });
        let returns_div = body.iter().any(|ins| {
            ins.code() == Code::Mov_r32_imm32
                && ins.op0_register() == size_arg
                && ins.immediate32() as usize == size_of::<Div>()
        });
        (consumes_vec && returns_div).then_some((site, target))
    });
    candidates
        .next()
        .filter(|_| candidates.next().is_none())
        .ok_or_else(|| "native composer action list append unavailable or ambiguous".to_owned())
}

fn arm64_element_stride(word: u32) -> bool {
    word & 0xffe0_fc00 == 0x8b00_1400
}

fn arm64_code(image: &Image, start: usize, end: usize) -> Option<Vec<(usize, u32, Ins)>> {
    image.read(start, end - start).map(|bytes| {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let (at, word) = (start + i * 4, u32::from_le_bytes(*chunk));
                (at, word, arm64::decode(word, at))
            })
            .collect::<Vec<_>>()
    })
}

fn arm64_append(
    image: &Image,
    render: usize,
    end: usize,
    filled: std::ops::Range<usize>,
    calls: std::ops::Range<usize>,
) -> Result<(usize, usize), String> {
    const SP: u8 = 31;
    let code = arm64_code(image, render, end).ok_or("composer code unavailable")?;
    let frame = code.iter().take(20).find_map(|&(_, _, ins)| match ins {
        Ins::Add {
            rd: rd @ 19..=28,
            rn: SP,
            imm: 0,
            flags: false,
        } => Some(rd),
        _ => None,
    });
    let mut candidates = code.iter().enumerate().filter_map(|(index, &(site, _, call))| {
        let Ins::Bl(target) = call else {
            return None;
        };
        if !calls.contains(&site) {
            return None;
        }
        // x1 points at a stack copy of the stock action list's Vec<AnyElement> header.
        let window = &code[index.checked_sub(16)?..index];
        let mut header = None;
        for &(_, word, ins) in window {
            header = match ins {
                Ins::Add {
                    rd: 1,
                    rn,
                    imm,
                    flags: false,
                } if rn == SP || Some(rn) == frame => Some((rn, imm)),
                Ins::Add {
                    rd: 1,
                    rn: 1,
                    imm,
                    flags: false,
                } => header.map(|(rn, base)| (rn, base + imm)),
                _ if arm64::writes_gpr(word, 1) => None,
                _ => header,
            };
        }
        let (base, header) = header?;
        let at = window.iter().position(|&(_, _, ins)| {
            matches!(ins, Ins::Store { rn, offset, simd: false, .. } if rn == base && offset == header + 16)
        })?;
        let Ins::Store { rt, .. } = window[at].2 else {
            return None;
        };
        let (_, _, len) = *window[..at]
            .iter()
            .rev()
            .find(|&&(_, word, _)| arm64::writes_gpr(word, rt))?;
        let Ins::Load {
            rn,
            offset,
            simd: false,
            ..
        } = len
        else {
            return None;
        };
        if rn != base {
            return None;
        }
        let list = offset - 16;
        // The renderer fills that list with 32-byte erased children after the send control.
        let seeded = code.iter().enumerate().any(|(i, &(at, _, load))| {
            filled.contains(&at)
                && matches!(load, Ins::Load { rn, offset, simd: false, .. } if rn == base && offset == list + 8)
                && code[i + 1..].iter().take(5).any(|&(_, word, _)| arm64_element_stride(word))
        });
        if !seeded {
            return None;
        }
        let (start, end) = image.function_bounds(target)?;
        if start != target {
            return None;
        }
        let body = arm64_code(image, start, end)?;
        // Native append walks the vector in AnyElement strides and moves a full Div to the output in x8.
        let consumes_vec = body.windows(2).any(|ops| {
            matches!(ops[0].2, Ins::Load { rn: 1, offset: 16, simd: false, .. }) && arm64_element_stride(ops[1].1)
        });
        let consumes_pair = body.windows(3).any(|ops| {
            let Ins::LoadPair { rn: 1, rt, rt2, offset: 8, size: 8, simd: false, .. } = ops[0].2 else { return false };
            arm64_element_stride(ops[2].1) && matches!(ops[2].2, Ins::AddReg { rn, rm, .. } if rn == rt && rm == rt2)
        });
        let returns_div = body.iter().any(|&(_, _, out)| {
            let Ins::MovReg { rd, rm: 8 } = out else {
                return false;
            };
            body.iter().any(|&(_, _, store)| {
                matches!(store, Ins::Store { rn, offset, simd: false, .. } if rn == rd && offset as usize == size_of::<Div>() - 8)
            })
        });
        ((consumes_vec || consumes_pair) && returns_div).then_some((site, target))
    });
    candidates
        .next()
        .filter(|_| candidates.next().is_none())
        .ok_or_else(|| "native composer action list append unavailable or ambiguous".to_owned())
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_composer_entry();
}

#[cfg(all(target_arch = "aarch64", not(target_os = "macos")))]
core::arch::global_asm!(
    ".globl eq_composer_entry",
    ".p2align 2",
    "eq_composer_entry:",
    "    adrp x16, {channel}",
    "    str x1, [x16, :lo12:{channel}]",
    "    adrp x16, {tramp}",
    "    ldr x16, [x16, :lo12:{tramp}]",
    "    br x16",
    channel = sym COMPOSER_CHANNEL,
    tramp = sym COMPOSER_TRAMP,
);

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
core::arch::global_asm!(
    ".globl _eq_composer_entry",
    ".p2align 2",
    "_eq_composer_entry:",
    "    adrp x16, {channel}@PAGE",
    "    str x1, [x16, {channel}@PAGEOFF]",
    "    adrp x16, {tramp}@PAGE",
    "    ldr x16, [x16, {tramp}@PAGEOFF]",
    "    br x16",
    channel = sym COMPOSER_CHANNEL,
    tramp = sym COMPOSER_TRAMP,
);

#[cfg(target_arch = "x86_64")]
type Compose = extern "C-unwind" fn(usize, usize, u64, usize, usize, usize) -> usize;

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn compose(out: usize, pane: usize, channel: u64, a: usize, b: usize, c: usize) -> usize {
    let previous = native::ELEMENTS.replace((0, 0));
    COMPOSER_CHANNEL.store(channel, Ordering::Relaxed);
    // SAFETY: set before the entry is patched.
    let original: Compose = unsafe { std::mem::transmute(COMPOSER_TRAMP.load(Ordering::Acquire)) };
    let built = original(out, pane, channel, a, b, c);
    native::ELEMENTS.set(previous);
    // SAFETY: Phoenix built the composer from this pane and its Context, the last argument, on the main thread.
    let _ = std::panic::catch_unwind(|| unsafe { super::composer::remember(pane, channel, c) });
    built
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
static CHILDREN: std::sync::OnceLock<SendChildren> = std::sync::OnceLock::new();

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
unsafe extern "C-unwind" fn send_row(input: *mut Div, state: *const *const u8) -> Div {
    use gpui::surface_layers::child_types;
    type Build = unsafe extern "C-unwind" fn(*mut Div, *const *const u8) -> Div;
    let original: Build = unsafe { std::mem::transmute(APPEND.load(Ordering::Acquire)) };
    let Some(&layout) = CHILDREN.get() else {
        return unsafe { original(input, state) };
    };
    let empty = unsafe { child_types(&*input, layout.field) }.is_some_and(|ids| ids.len() == 0);
    let disabled = unsafe { **state == 1 && **state.add(2) == 1 };
    let row = unsafe { original(input, state) };
    if !gpui::is_ready() {
        return row;
    }
    let (no_actions, only_send) = unsafe { child_types(&row, layout.field) }
        .map_or((false, false), |ids| (ids.len() == 0, layout.only_send(ids)));
    if no_actions {
        return row;
    }
    let (buttons, wrappers) = split_wrappers(composer_entries(), disabled && empty && only_send);
    let g = Gpui;
    let row = match buttons {
        None => {
            reset_actions();
            let hidden = g.style(row, |style| style.put(style.layout.display, 3u8));
            g.child(g.flex(g.div()), hidden)
        }
        Some(buttons) if buttons.is_empty() => {
            reset_actions();
            row
        }
        Some(buttons) => g.child(render_actions(&g, g.flex(g.div()), &buttons), row),
    };
    add_buttons(&g, row, &wrappers)
}

type Append = unsafe extern "C-unwind" fn(*mut Div, *const [usize; 3]) -> Div;

unsafe extern "C-unwind" fn append(parent: *mut Div, list: *const [usize; 3]) -> Div {
    // SAFETY: the locator verifies a Div return (indirect in x8 on arm64) and the native action list.
    let original: Append = unsafe { std::mem::transmute(APPEND.load(Ordering::Acquire)) };
    let recorded = native::ELEMENTS.take();
    if !gpui::is_ready() || unsafe { (*list)[2] } == 0 {
        return unsafe { original(parent, list) };
    }
    let disabled = {
        // SAFETY: The locator checks the 32-byte stride. Only the initialized element pointer is read.
        unsafe {
            let [_, data, len] = *list;
            let elements = data as *const [usize; 4];
            native::only_disabled_send(recorded, (0..len).map(|i| (*elements.add(i))[0]))
        }
    };

    let (buttons, wrappers) = split_wrappers(composer_entries(), disabled);
    let g = Gpui;
    let Some(buttons) = buttons else {
        reset_actions();
        let row = unsafe { original(parent, list) };
        let hidden = g.style(row, |style| style.put(style.layout.display, 3u8));
        return add_buttons(&g, g.child(g.flex(g.div()), hidden), &wrappers);
    };
    let collapse = cfg!(windows)
        && buttons
            .iter()
            .any(|entry| collapsible_menu::matches(entry, collapsible_menu::COMPOSER));
    if !collapse && !buttons.is_empty() {
        // SAFETY: the native append still owns its initialized parent.
        unsafe { parent.write(render_actions(&g, parent.read(), &buttons)) };
    } else if buttons.is_empty() {
        reset_actions();
    }
    let row = unsafe { original(parent, list) };
    let row = if collapse {
        render_actions(&g, row, &buttons)
    } else {
        row
    };
    add_buttons(&g, row, &wrappers)
}

pub fn install(image: &Image) -> String {
    use crate::utils::hook::{Hook, replace_direct_call};
    let row = match action_row(image) {
        Ok(row) => row,
        Err(err) => return format!("chat_bar: {err}"),
    };
    #[cfg(target_arch = "aarch64")]
    let compose = eq_composer_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let compose = compose as *const () as usize;
    let append = append as *const () as usize;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    let append = if let Some(layout) = row.children {
        if CHILDREN.set(layout).is_err() {
            return "chat_bar: Send row already prepared".into();
        }
        send_row as *const () as usize
    } else {
        append
    };
    // SAFETY: `row.caller` is the composer render's only caller. On x86-64 it reads the six arguments the
    // detour forwards, on arm64 `_eq_composer_entry` keeps every register.
    let hook = match unsafe { Hook::install(row.caller, compose, &COMPOSER_TRAMP) } {
        Ok(h) => h,
        Err(err) => return format!("chat_bar: hook install failed at {:#x}: {err}", row.caller),
    };
    let relay = replace_direct_call(image, row.site, row.append, append, || {
        APPEND.store(row.append, Ordering::Release);
        Ok(())
    });
    if let Err(err) = relay {
        // SAFETY: the hook was installed above and nothing else patched its entry.
        if !unsafe { hook.remove() } {
            return format!("chat_bar: {err}, composer hook left at {:#x}", row.caller - image.base);
        }
        return format!("chat_bar: {err}");
    }
    std::mem::forget(hook);
    if row.children.is_none()
        && let Err(err) = native::install(image, &row)
    {
        crate::log(&format!("chat_bar: disabled Send detection unavailable, {err}"));
    }
    sync_menu();
    format!(
        "chat_bar: native composer action row at {:#x}, render at {:#x}",
        row.site - image.base,
        row.render - image.base
    )
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn a_closed_wrapper_hides_the_row_and_inner_wrappers() {
        use serde_json::json;
        let mut entries = [
            ("outer", json!({"chatBarButtonWrapper": {"open": true, "priority": 1}})),
            ("button", json!({})),
            ("inner", json!({"chatBarButtonWrapper": {"open": true}})),
            ("toggle", json!({"chatBarButtonWrapper": {"open": false}})),
        ]
        .into_iter()
        .map(|(id, meta)| super::ExtensionEntry {
            slot: "chat_button".into(),
            target: String::new(),
            owner: "Test".into(),
            id: id.into(),
            meta,
            hidden: false,
        })
        .collect::<Vec<_>>();
        let (buttons, wrappers) = super::split_wrappers(entries.clone(), false);
        assert!(buttons.is_none());
        assert_eq!(
            wrappers.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["toggle", "outer"]
        );
        entries[3].meta["chatBarButtonWrapper"]["open"] = json!(true);
        let (buttons, wrappers) = super::split_wrappers(entries, false);
        assert_eq!(
            buttons.unwrap().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["button"]
        );
        assert_eq!(
            wrappers.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["inner", "toggle", "outer"]
        );
    }

    #[test]
    fn the_toggle_does_not_count_itself_as_an_enabled_button() {
        use serde_json::json;
        let mut entries = [
            (
                "toggle",
                json!({"chatBarButtonWrapper": {"open": false, "hideWhenDisabled": true}}),
            ),
            ("other", json!({"chatBarButtonWrapper": {"open": true}})),
            ("button", json!({"disabled": true})),
        ]
        .into_iter()
        .map(|(id, meta)| super::ExtensionEntry {
            slot: "chat_button".into(),
            target: String::new(),
            owner: "Test".into(),
            id: id.into(),
            meta,
            hidden: false,
        })
        .collect::<Vec<_>>();
        assert!(super::split_wrappers(entries.clone(), false).0.is_none());
        let (buttons, wrappers) = super::split_wrappers(entries.clone(), true);
        assert_eq!(buttons.unwrap()[0].id, "button");
        assert_eq!(wrappers.len(), 1);
        assert_eq!(wrappers[0].id, "other");
        entries[2].meta = json!({"disabled": true, "node": {}});
        assert!(super::split_wrappers(entries.clone(), true).0.is_none());
        entries[2].meta = json!({});
        assert!(super::split_wrappers(entries.clone(), true).0.is_none());
        entries.pop();
        entries[0].meta["chatBarButtonWrapper"]["open"] = json!(true);
        assert_eq!(super::split_wrappers(entries, true).1.len(), 1);
    }
    #[test]
    fn locates_the_composer_action_row() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let row = super::action_row(&image).expect("composer action row");
            let mut pins = Pins::open(&image, "chat_bar");
            pins.address("entry", row.render);
            pins.address("caller", row.caller);
            pins.address("action_row", row.site);
            pins.address("append", row.append);
            if let Some(layout) = row.children {
                pins.pin("children_offset", crate::utils::pins::Offset(layout.field));
                pins.address("send_vtable", layout.send);
                pins.address("divider_vtable", layout.divider);
                continue;
            }
            let actions = super::native::locate(&image, &row).unwrap();
            pins.address("send", actions.send);
            pins.pin("send_disabled_offset", crate::utils::pins::Offset(actions.disabled));
            pins.address("divider_site", actions.divider.0);
            pins.address("divider", actions.divider.1);
        }
    }
}
