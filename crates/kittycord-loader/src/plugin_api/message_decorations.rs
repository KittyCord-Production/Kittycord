//! Live native Message Decorations (`equicord.ui.messageDecorations`) and
//! Message Accessories (`equicord.ui.messageAccessories`) injection hook.
//!
//! Hooks Phoenix's `MessageRow::render` (located by its `message_row.rs`
//! column 32, 19 and 34 panic locations).
//! When visible `message_decoration` and/or `message_accessory` entries exist
//! in `crate::plugin_api::extensions`, wraps the rendered 32-byte `AnyElement` in a full-width
//! `flex_col` with a compact decoration badge bar above and an accessory strip
//! below the message row, both dispatching `equicord:extension-click` on click.

use core::ffi::c_void;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU64;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};
use serde_json::json;

use crate::components::gpui::{self, Div, Gpui, Places};
use crate::components::settings::tabs::plugins::MOST_NODE_CONTROLS;
use crate::plugin_api::extensions::ExtensionEntry;
use crate::utils::arguments::Abi;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow;
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{Mem, Op, Operand, Reg};
use crate::utils::sys::is_plausible_ptr;

#[path = "message_row_accessories.rs"]
mod native_accessories;

#[path = "message_header.rs"]
mod header;

pub(crate) use native_accessories::runtime::append_icon;
#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) use native_accessories::runtime::append_nickname_icons;
#[cfg(any(target_arch = "x86_64", all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) use native_accessories::runtime::hosts_views;

static MESSAGE_ROW_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROW_THEME_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROW_THEME_PALETTE_OFF: AtomicUsize = AtomicUsize::new(0x50);
static ROW_THEME_SECONDARY_OFF: AtomicUsize = AtomicUsize::new(0x60);
static ROW_THEME_FLAG1_OFF: AtomicUsize = AtomicUsize::new(0x166);
static ROW_THEME_FLAG2_OFF: AtomicUsize = AtomicUsize::new(0x167);
static ROW_THEME_SIZE: AtomicUsize = AtomicUsize::new(ROW_THEME_RCBOX_SIZE);
static ROW_SEQ: AtomicUsize = AtomicUsize::new(0);

const MAX_DECORATIONS: usize = 6;
const MAX_NICKNAME_ICONS: usize = 4;
const MAX_POPOVERS: usize = 6;
const ROW_ID_SLOTS: usize = 1024;
static RENDERED_ROWS: Mutex<[(u64, u64); ROW_ID_SLOTS]> = Mutex::new([(0, 0); ROW_ID_SLOTS]);

pub(crate) fn was_rendered(channel_id: u64, message_id: u64) -> bool {
    channel_id != 0
        && message_id != 0
        && RENDERED_ROWS
            .lock()
            .is_ok_and(|rows| rows[message_id as usize % ROW_ID_SLOTS] == (channel_id, message_id))
}

fn rendered_channel(message_id: u64) -> Option<u64> {
    let (channel_id, rendered) = RENDERED_ROWS.lock().ok()?[message_id as usize % ROW_ID_SLOTS];
    (message_id != 0 && rendered == message_id && channel_id != 0).then_some(channel_id)
}

pub(crate) fn remember_rendered(channel_id: u64, message_id: u64) {
    if channel_id != 0
        && message_id != 0
        && let Ok(mut rows) = RENDERED_ROWS.lock()
    {
        rows[message_id as usize % ROW_ID_SLOTS] = (channel_id, message_id);
    }
}

static REDRAW_QUEUED: AtomicBool = AtomicBool::new(false);

pub(crate) fn request_redraw() {
    if !REDRAW_QUEUED.swap(true, Ordering::AcqRel)
        && crate::plugin_api::notifications::on_app(redraw_accessories).is_err()
    {
        REDRAW_QUEUED.store(false, Ordering::Release);
    }
}

fn redraw_accessories(app: *mut c_void) {
    REDRAW_QUEUED.store(false, Ordering::Release);
    Gpui::notify_current_view(app);
    #[cfg(any(target_arch = "x86_64", all(target_os = "macos", target_arch = "aarch64")))]
    if gpui::workspace_id() == 0 {
        // Channel navigation can supply the Workspace before settings has
        // captured it, and when the settings sidebar is unavailable.
        Gpui::notify_view(app, crate::patches::open_channel::workspace_accessory_id());
    }
}

fn accessory_index(len: usize, position: Option<f64>) -> usize {
    let Some(position) = position else { return len };
    let index = if position < 0.0 {
        len as f64 + position
    } else {
        position
    } as isize;
    if index < 0 {
        len.saturating_sub(index.unsigned_abs())
    } else {
        (index as usize).min(len)
    }
}
/// Every row kind, in the order their buttons take places in a row.
const ROW_KINDS: [RowKind; 4] = [
    RowKind::Decoration,
    RowKind::NicknameIcon,
    RowKind::Accessory,
    RowKind::Popover,
];
const ROW_SLOTS: [&str; ROW_KINDS.len()] = {
    let mut slots = [""; ROW_KINDS.len()];
    let mut at = 0;
    while at < ROW_KINDS.len() {
        slots[at] = ROW_KINDS[at].slot();
        at += 1;
    }
    slots
};
const MOST_ROW_BUTTONS: usize = buttons_before(ROW_KINDS.len());

/// How many buttons the first `count` kinds of `ROW_KINDS` take in a row.
const fn buttons_before(count: usize) -> usize {
    let mut buttons = 0;
    let mut at = 0;
    while at < count {
        buttons += ROW_KINDS[at].most();
        at += 1;
    }
    buttons
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    Decoration,
    NicknameIcon,
    Accessory,
    Popover,
}

impl RowKind {
    const fn slot(self) -> &'static str {
        match self {
            RowKind::Decoration => "message_decoration",
            RowKind::NicknameIcon => "nickname_icon",
            RowKind::Accessory => "message_accessory",
            RowKind::Popover => "message_popover",
        }
    }

    const fn most(self) -> usize {
        match self {
            RowKind::Decoration => MAX_DECORATIONS,
            RowKind::NicknameIcon => MAX_NICKNAME_ICONS,
            RowKind::Accessory => 0,
            RowKind::Popover => MAX_POPOVERS,
        }
    }

    const fn first_button(self) -> usize {
        buttons_before(self as usize)
    }
}

static ROW_MSG_IDS: [AtomicU64; ROW_ID_SLOTS] = [const { AtomicU64::new(0) }; ROW_ID_SLOTS];
static ROW_CH_IDS: [AtomicU64; ROW_ID_SLOTS] = [const { AtomicU64::new(0) }; ROW_ID_SLOTS];
static HOVERED_ROW_MSG_ID: AtomicU64 = AtomicU64::new(0);

/// Returns the snowflake of the `MessageRow` currently under the pointer, or `0` when none.
pub fn hovered_message_id() -> u64 {
    HOVERED_ROW_MSG_ID.load(Ordering::Acquire)
}

fn on_row_hover_change(msg_id: u64, entered: bool, app: *mut c_void) {
    if entered && msg_id != 0 {
        let mut ch_id = 0u64;
        let direct = (msg_id as usize) % ROW_ID_SLOTS;
        if ROW_MSG_IDS[direct].load(Ordering::Relaxed) == msg_id {
            ch_id = ROW_CH_IDS[direct].load(Ordering::Relaxed);
        } else {
            for idx in 0..ROW_ID_SLOTS {
                if ROW_MSG_IDS[idx].load(Ordering::Relaxed) == msg_id {
                    ch_id = ROW_CH_IDS[idx].load(Ordering::Relaxed);
                    break;
                }
            }
        }
        let guild_id = crate::plugin_api::extensions::live_context().guild_id;
        crate::plugin_api::extensions::record_hovered_message(msg_id, ch_id, guild_id);
        super::message_accessories::invalidate_slot(super::message_accessories::POPOVER, ch_id, msg_id);
    }
    Gpui::notify_current_view(app);
}

static ROW_MSG_ARC_OFFSET: AtomicUsize = AtomicUsize::new(0);
static MSG_ID_OFFSET: AtomicUsize = AtomicUsize::new(0);
static MSG_CONTENT_OFFSET: AtomicUsize = AtomicUsize::new(0);

pub fn locate_message_row_render(image: &Image) -> Result<usize, String> {
    let (nineteen, thirty_four) = (
        image.functions_at_column(b"message_row.rs", 19),
        image.functions_at_column(b"message_row.rs", 34),
    );
    choose(
        image.functions_at_column(b"message_row.rs", 32),
        Survivors::One,
        |function| {
            if !nineteen.contains(&function) {
                return Err(format!("{:#x} lacks the column 19 location", function.0));
            }
            if !thirty_four.is_empty() && !thirty_four.contains(&function) {
                return Err(format!("{:#x} lacks the column 34 location", function.0));
            }
            Ok(function.0)
        },
    )
    .named("MessageRow::render")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowFields {
    pub message: usize,
    pub id: usize,
}

fn locate_row_content_offset(image: &Image, render: usize, row: RowFields) -> Result<usize, String> {
    const ARC_HEADER: usize = 2 * size_of::<usize>();
    if !matches!(crate::utils::arguments::abi(image), Ok(Abi::Win64)) {
        return super::message_content_layout::unix_content(image, render, row.id);
    }
    let (id, content) = super::message_content_layout::fields(image)?;
    if row.id != id + ARC_HEADER {
        return Err("message content locator refers to a different record layout".to_owned());
    }
    Ok(content + ARC_HEADER)
}

// The render compares the message id with the channel id that follows it (a thread starter).
pub fn locate_row_fields(image: &Image, row_render: usize) -> Result<RowFields, String> {
    let (from, to) = image
        .function_bounds(row_render)
        .ok_or("MessageRow::render bounds missing")?;
    let mut steps = Vec::new();
    flow::walk::<()>(image, from, to, |insn, state| {
        let load = match insn.op {
            Op::Load {
                dst,
                pair,
                mem: mem @ Mem { base: Some(base), .. },
                size: 8,
            } if dst.0 < Reg::SP.0 && base != Reg::SP && !matches!(state.value(base), flow::Value::Stack(_)) => {
                Some((dst, base, mem.accessed(), pair.is_some()))
            }
            _ => None,
        };
        let compare = match insn.op {
            Op::Compare {
                lhs: Operand::Reg(lhs),
                rhs:
                    Operand::Mem(Mem {
                        base: Some(base),
                        offset,
                        ..
                    }),
            } => Some((lhs, base, offset)),
            _ => None,
        };
        steps.push((load, compare));
        ControlFlow::Continue(())
    });
    let mut found = BTreeSet::new();
    for (i, &(load, _)) in steps.iter().enumerate() {
        let Some((arc, _, message, false)) = load else {
            continue;
        };
        if !(0x400..0x1000).contains(&message) {
            continue;
        }
        for &(next, _) in steps.iter().skip(i + 1).take(4) {
            let Some((id_reg, base, id, pair)) = next else {
                continue;
            };
            if base != arc || !(0x100..0x400).contains(&id) {
                continue;
            }
            let compares = steps
                .iter()
                .skip(i + 1)
                .take(6)
                .any(|&(_, compare)| compare == Some((id_reg, arc, id + 8)));
            if pair || compares {
                found.insert((message as usize, id as usize));
            }
        }
    }
    if found.len() > 1 {
        found.retain(|&(message, id)| locate_row_content_offset(image, row_render, RowFields { message, id }).is_ok());
    }
    match found.into_iter().collect::<Vec<_>>()[..] {
        [(message, id)] => Ok(RowFields { message, id }),
        ref all => Err(format!(
            "message fields in MessageRow::render not unique ({} matches)",
            all.len()
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageRowThemeTarget {
    pub addr: usize,
    pub palette_off: usize,
    pub secondary_off: usize,
    pub flag1_off: usize,
    pub flag2_off: usize,
    pub rcbox_size: usize,
}

/// Locate Phoenix's `MessageRowTheme::with_flags(&Rc<MessageRowTheme>, flag1, flag2) -> Rc<MessageRowTheme>`
/// among the direct callees of `MessageRow::render` using pure structural decode (zero hex
/// patterns): the unique callee whose prologue compares two consecutive byte flags (`f` and `f+1`)
/// and clones a `Cow<Palette>` + `Option<Cow<Palette>>` pair (`pal_off` and `pal_off + 0x10`) via
/// the same clone helper.
pub fn locate_message_row_theme_resolve(image: &Image, row_render: usize) -> Result<MessageRowThemeTarget, String> {
    let Some((from, to)) = image.function_bounds(row_render) else {
        return Err("MessageRow::render bounds missing".to_owned());
    };
    if !image.arm64 {
        let first = match crate::utils::arguments::abi(image) {
            Ok(Abi::SysV) => Register::RDI,
            Ok(Abi::Win64 | Abi::Arm64) | Err(_) => Register::RCX,
        };
        let decode = |start: usize, len: usize| -> Vec<Instruction> {
            image
                .read(start, len)
                .map(|code| {
                    Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE)
                        .into_iter()
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut callees: Vec<usize> = image
            .branches(from, to, Callees::CODE_CALLS)
            .into_iter()
            .map(|(_, target)| target)
            .collect();
        callees.sort_unstable();
        callees.dedup();
        let mut matches = Vec::new();
        for callee in callees {
            let Some((cf, ct)) = image.function_bounds(callee) else {
                continue;
            };
            if cf != callee || ct - cf < 0x100 || ct - cf > 0x1000 {
                continue;
            }
            let insns: Vec<Instruction> = decode(cf, (ct - cf).min(0x200)).into_iter().take(64).collect();
            let Some(rc) = insns.iter().find_map(|ins| {
                (ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Register
                    && ins.op1_kind() == OpKind::Memory
                    && ins.memory_base() == first
                    && ins.memory_index() == Register::None
                    && ins.memory_displacement64() == 0
                    && ins.memory_size() == MemorySize::UInt64)
                    .then(|| ins.op0_register())
            }) else {
                continue;
            };
            let at_rc = |ins: &Instruction| {
                ins.op_kinds().any(|kind| kind == OpKind::Memory)
                    && ins.memory_base() == rc
                    && ins.memory_index() == Register::None
            };
            let flags: Vec<usize> = insns
                .iter()
                .filter(|ins| {
                    ins.mnemonic() == Mnemonic::Cmp
                        && ins.op_kinds().any(|kind| kind == OpKind::Register)
                        && ins.memory_size() == MemorySize::UInt8
                        && at_rc(ins)
                })
                .map(|ins| ins.memory_displacement64() as usize)
                .filter(|offset| (0x100..0x400).contains(offset))
                .collect();
            // Canary leaves a one-byte gap between the two flags.
            let Some(&flag1_off) = flags
                .iter()
                .find(|&&offset| flags.iter().any(|&other| other > offset && other - offset <= 2))
            else {
                continue;
            };
            let Some(flag2_off) = flags.iter().copied().filter(|&other| other > flag1_off).min() else {
                continue;
            };
            let clones: Vec<(usize, usize)> = insns
                .windows(2)
                .filter_map(|pair| {
                    (pair[0].mnemonic() == Mnemonic::Lea && pair[0].op0_register() == first && at_rc(&pair[0]))
                        .then(|| {
                            Some((
                                pair[0].memory_displacement64() as usize,
                                gpui::call_target(image, &pair[1])?,
                            ))
                        })
                        .flatten()
                })
                .collect();
            let loads: Vec<usize> = insns
                .iter()
                .filter(|ins| ins.mnemonic() == Mnemonic::Mov && ins.memory_size() == MemorySize::UInt64 && at_rc(ins))
                .map(|ins| ins.memory_displacement64() as usize)
                .collect();
            // Canary inlines both clones: the second one's tag is loaded and compared with -1, its None.
            let inlined = || {
                insns.windows(2).find_map(|pair| {
                    let offset = (pair[0].memory_displacement64() as usize).checked_sub(0x10)?;
                    (pair[0].mnemonic() == Mnemonic::Mov
                        && pair[0].op0_kind() == OpKind::Register
                        && at_rc(&pair[0])
                        && pair[1].mnemonic() == Mnemonic::Cmp
                        && pair[1].op0_register() == pair[0].op0_register()
                        && pair[1].try_immediate(1).is_ok_and(|imm| imm == u64::MAX)
                        && loads.contains(&offset)
                        && loads.contains(&(offset + 8)))
                    .then_some(offset)
                })
            };
            let found = clones
                .iter()
                .find(|&&(offset, clone)| (0x10..=0x120).contains(&offset) && clones.contains(&(offset + 0x10, clone)))
                .map(|&(offset, _)| offset)
                .or_else(inlined);
            if let Some(palette_off) = found {
                matches.push(MessageRowThemeTarget {
                    addr: callee,
                    palette_off,
                    secondary_off: palette_off + 0x10,
                    flag1_off,
                    flag2_off,
                    rcbox_size: ROW_THEME_RCBOX_SIZE,
                });
            }
        }
        return match matches[..] {
            [only] => Ok(only),
            _ => Err(format!(
                "MessageRowTheme::with_flags not unique ({} matches)",
                matches.len()
            )),
        };
    }
    let mut callees: Vec<usize> = image.calls_in(from, to).into_iter().map(|(_, t)| t).collect();
    callees.sort_unstable();
    callees.dedup();

    let decode_at = |at: usize, count: usize| -> Option<Vec<Ins>> {
        Some(
            image
                .read(at, count * 4)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(i, c)| arm64::decode(u32::from_le_bytes(*c), at + i * 4))
                .collect(),
        )
    };
    let mut matches = Vec::new();
    for callee in callees {
        let Some((cf, ct)) = image.function_bounds(callee) else {
            continue;
        };
        if cf != callee || ct <= cf || ct - cf < 0x100 || ct - cf > 0x1000 {
            continue;
        }
        let scan_len = (ct - cf).min(48 * 4);
        let Some(bytes) = image.read(cf, scan_len) else {
            continue;
        };
        let insns: Vec<Ins> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, c)| arm64::decode(u32::from_le_bytes(*c), cf + i * 4))
            .collect();

        // 1. Find two consecutive 1-byte loads `[base, #f]` and `[base, #(f+1)]` (`f >= 0x100`)
        //    in the first 24 instructions (the fast-path flag comparison).
        let mut byte_loads: Vec<(u8, usize)> = Vec::new();
        for ins in insns.iter().take(24) {
            if let Ins::Load {
                rn,
                offset,
                size: 1,
                simd: false,
                ..
            } = *ins
                && (0x100..0x400).contains(&offset)
            {
                byte_loads.push((rn, offset as usize));
            }
        }
        let flag_pair = byte_loads.iter().find_map(|&(rn, off)| {
            byte_loads
                .iter()
                .any(|&(rn2, off2)| rn2 == rn && off2 == off + 1)
                .then_some((rn, off))
        });
        let Some((base_reg, flag1_off)) = flag_pair else {
            continue;
        };

        // 2. Find `add x0, base_reg, #pal_off` followed by `bl clone_fn`, and a second `bl clone_fn`
        //    after loading `[reg, #(pal_off + 0x10)]` (the `Option<Cow<Palette>>` secondary field).
        let mut found_pal = None;
        for (idx, ins) in insns.iter().enumerate() {
            let Ins::Add { rd: 0, rn, imm, .. } = *ins else {
                continue;
            };
            if rn != base_reg || !(0x10..=0x120).contains(&imm) {
                continue;
            }
            let Some(&Ins::Bl(clone_fn)) = insns.get(idx + 1) else {
                continue;
            };
            let sec_off = imm + 0x10;
            let tail = &insns[idx + 2..];
            let loads_sec = tail.iter().any(|&i| {
                matches!(
                    i,
                    Ins::Load {
                        offset,
                        size: 8,
                        simd: false,
                        ..
                    } if offset == sec_off
                )
            });
            let clones_twice = tail.contains(&Ins::Bl(clone_fn));
            let clones_both_inside = decode_at(clone_fn, 16).is_some_and(|inner| {
                inner.iter().any(|&i| {
                    matches!(
                        i,
                        Ins::Load {
                            rn: 0,
                            offset: 0x10,
                            size: 8,
                            simd: false,
                            ..
                        }
                    )
                }) && inner
                    .iter()
                    .enumerate()
                    .any(|(n, &i)| matches!(i, Ins::Bl(_)) && inner[n + 1..].contains(&i))
            });
            if (loads_sec && clones_twice) || clones_both_inside {
                found_pal = Some((imm as usize, sec_off as usize));
                break;
            }
        }
        // Newer ARM64 builds inline `Cow<Palette>::clone` (`ldp tag, ptr, [base, #pal_off]; cbz tag`)
        // followed by `Option<Cow<Palette>>::clone` (`ldr tag2, [base, #(pal_off + 0x10)]; cmn tag2, #1`).
        if found_pal.is_none() {
            for (idx, ins) in insns.iter().enumerate() {
                let (tag_reg, pal_off) = match *ins {
                    Ins::LoadPair {
                        rt,
                        rn,
                        offset,
                        size: 8,
                        simd: false,
                        ..
                    } if rn == base_reg && (0x10..=0x120).contains(&offset) => (rt, offset),
                    Ins::Load {
                        rt,
                        rn,
                        offset,
                        size: 8,
                        simd: false,
                        ..
                    } if rn == base_reg && (0x10..=0x120).contains(&offset) => (rt, offset),
                    _ => continue,
                };
                let tail = &insns[idx + 1..];
                let checks_static = tail.iter().take(4).any(|&i| {
                    matches!(
                        i,
                        Ins::Cbz {
                            rt,
                            nonzero: false,
                            ..
                        } if rt == tag_reg
                    )
                });
                if !checks_static {
                    continue;
                }
                let sec_off = pal_off + 0x10;
                let checks_none_sec = tail.iter().enumerate().any(|(j, &i)| {
                    let sec_tag = match i {
                        Ins::Load {
                            rt,
                            rn,
                            offset,
                            size: 8,
                            simd: false,
                            ..
                        }
                        | Ins::LoadPair {
                            rt,
                            rn,
                            offset,
                            size: 8,
                            simd: false,
                            ..
                        } if rn == base_reg && offset == sec_off => rt,
                        _ => return false,
                    };
                    tail[j + 1..].iter().take(3).any(|&k| {
                        matches!(
                            k,
                            Ins::Add {
                                rd: 31,
                                rn,
                                imm: 1,
                                flags: true,
                            } if rn == sec_tag
                        )
                    })
                });
                if checks_none_sec {
                    found_pal = Some((pal_off as usize, sec_off as usize));
                    break;
                }
            }
        }
        let Some((palette_off, secondary_off)) = found_pal else {
            continue;
        };
        let mut rcbox_sizes: Vec<usize> = image
            .calls_in(cf, ct)
            .into_iter()
            .filter_map(|(_, rc_new)| {
                let body = decode_at(rc_new, 32)?;
                let imms: Vec<u64> = body
                    .iter()
                    .filter_map(|&i| match i {
                        Ins::Bl(snippet) => decode_at(snippet, 6),
                        _ => None,
                    })
                    .flatten()
                    .chain(body.iter().copied())
                    .filter_map(|i| match i {
                        Ins::Mov { imm, .. } => Some(imm),
                        _ => None,
                    })
                    .collect();
                imms.iter()
                    .find(|&&size| size > flag1_off as u64 && size < 0x400 && imms.contains(&(size + 0x10)))
                    .map(|&size| size as usize + 0x10)
            })
            .collect();
        rcbox_sizes.sort_unstable();
        rcbox_sizes.dedup();
        if let [rcbox_size] = rcbox_sizes[..] {
            matches.push(MessageRowThemeTarget {
                addr: callee,
                palette_off,
                secondary_off,
                flag1_off,
                flag2_off: flag1_off + 1,
                rcbox_size,
            });
        }
    }
    match matches[..] {
        [only] => Ok(only),
        _ => Err(format!(
            "MessageRowTheme::with_flags not unique ({} matches)",
            matches.len()
        )),
    }
}

const ROW_THEME_RCBOX_SIZE: usize = 0x170;

fn hash_row_theme_non_palette(
    orig_rc: *const u8,
    pal_off: usize,
    sec_off: usize,
    flag1_off: usize,
    flag2_off: usize,
) -> u64 {
    let mut h = FNV1A_64_OFFSET;
    let mut feed = |start: usize, end: usize| {
        if end <= start {
            return;
        }
        // SAFETY: `orig_rc` is a live `RcBox<MessageRowTheme>` of size `ROW_THEME_SIZE`.
        let slice = unsafe { core::slice::from_raw_parts(orig_rc.add(start), end - start) };
        h = fnv1a_64(h, slice);
    };
    feed(0x10, pal_off);
    feed(sec_off + 0x10, flag1_off);
    feed(flag1_off + 1, flag2_off);
    feed(flag2_off + 1, ROW_THEME_SIZE.load(Ordering::Relaxed));
    h
}

extern "C-unwind" fn eq_message_row_theme_detour(theme_rc_ptr: *const *mut u8, flag1: u8, flag2: u8) -> *mut u8 {
    let tramp = ROW_THEME_TRAMP.load(Ordering::Acquire);
    let orig: extern "C-unwind" fn(*const *mut u8, u8, u8) -> *mut u8 = unsafe { core::mem::transmute(tramp) };
    if !crate::components::theme_engine::is_deleted_text_override() || theme_rc_ptr.is_null() {
        return orig(theme_rc_ptr, flag1, flag2);
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `theme_rc_ptr` is Phoenix's `&Rc<MessageRowTheme>`.
        let orig_rc = unsafe { *theme_rc_ptr };
        if !is_plausible_ptr(orig_rc as usize) {
            return orig(theme_rc_ptr, flag1, flag2);
        }
        let pal_off = ROW_THEME_PALETTE_OFF.load(Ordering::Relaxed);
        let sec_off = ROW_THEME_SECONDARY_OFF.load(Ordering::Relaxed);
        let flag1_off = ROW_THEME_FLAG1_OFF.load(Ordering::Relaxed);
        let flag2_off = ROW_THEME_FLAG2_OFF.load(Ordering::Relaxed);
        let pal_tag = unsafe { orig_rc.add(pal_off).cast::<u64>().read_unaligned() };
        let pal_raw = unsafe { orig_rc.add(pal_off + 8).cast::<usize>().read_unaligned() };
        let src_palette_addr = match pal_tag {
            0 => pal_raw,
            1 => pal_raw.wrapping_add(0x10 + crate::components::theme_engine::palette_offset()),
            2 => pal_raw.wrapping_add(0x10),
            _ => return orig(theme_rc_ptr, flag1, flag2),
        };
        if !is_plausible_ptr(src_palette_addr) {
            return orig(theme_rc_ptr, flag1, flag2);
        }
        let is_light = crate::api::styles::host_light_mode();
        let red_palette = crate::components::theme_engine::deleted_text_palette(
            src_palette_addr as *const crate::components::theme_engine::Palette,
            is_light,
        );
        if red_palette.is_null() {
            return orig(theme_rc_ptr, flag1, flag2);
        }
        let meta_hash = hash_row_theme_non_palette(orig_rc, pal_off, sec_off, flag1_off, flag2_off);
        let key = (red_palette as usize, flag1, flag2, meta_hash);

        type RowThemes = HashMap<(usize, u8, u8, u64), usize>;
        static CACHE: Mutex<Option<RowThemes>> = Mutex::new(None);
        {
            let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&cached_addr) = guard.as_ref().and_then(|m| m.get(&key)) {
                let red_rc = cached_addr as *mut u8;
                // SAFETY: `red_rc` is a cached immortal `RcBox<MessageRowTheme>` created by Phoenix's own clone path.
                unsafe {
                    let strong = red_rc.cast::<usize>();
                    if strong.read() < (1usize << 30) {
                        strong.write(1usize << 40);
                    }
                }
                return red_rc;
            }
        }

        // Force Phoenix's slow-clone path (`flag1 ^ 1`) so Phoenix allocates and clones every field
        // of `RcBox<MessageRowTheme>` using its own allocator, then restore `flag1` and swap the
        // palette pointer to our leaked `&'static Palette` (`tag = 0`).
        let red_rc = orig(theme_rc_ptr, flag1 ^ 1, flag2);
        if !is_plausible_ptr(red_rc as usize) || red_rc == orig_rc {
            return orig(theme_rc_ptr, flag1, flag2);
        }
        // SAFETY: `red_rc` is a freshly allocated unique `RcBox<MessageRowTheme>` (`strong == 1`).
        unsafe {
            red_rc.add(flag1_off).write(flag1);
            red_rc.add(pal_off).cast::<u64>().write_unaligned(0u64);
            red_rc
                .add(pal_off + 8)
                .cast::<usize>()
                .write_unaligned(red_palette as usize);
            red_rc.add(sec_off).cast::<usize>().write_unaligned(usize::MAX);
            red_rc.add(sec_off + 8).cast::<usize>().write_unaligned(0usize);
            red_rc.cast::<usize>().write(1usize << 40);
        }
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() >= 32 {
            map.clear();
        }
        map.insert(key, red_rc as usize);
        red_rc
    }))
    .unwrap_or_else(|_| orig(theme_rc_ptr, flag1, flag2))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowIds {
    message: u64,
    channel: u64,
    author: u64,
}

fn slot_arg(kind: RowKind, entry: &ExtensionEntry, row: RowIds) -> String {
    format!(
        "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}",
        kind.slot(),
        entry.owner,
        entry.id,
        row.message,
        row.channel,
        row.author
    )
}

fn slot_payload(arg: &str, ctx: &crate::plugin_api::extensions::LiveUiContext) -> Option<serde_json::Value> {
    let mut parts = arg.split('\x1f');
    let (slot, owner, id) = (parts.next()?, parts.next()?, parts.next()?);
    let mut row_id = || parts.next()?.parse::<u64>().ok();
    let row = RowIds {
        message: row_id()?,
        channel: row_id()?,
        author: row_id()?,
    };
    let target = parts.next().unwrap_or("");
    let or_live = |row: u64, live: u64| if row != 0 { row } else { live };
    let msg_id = or_live(row.message, ctx.message_id);
    let ch_id = or_live(row.channel, ctx.channel_id);
    let user_id = or_live(row.author, ctx.user_id);
    let mut payload = json!({
        "slot": slot,
        "owner": owner,
        "id": id,
    });
    if !target.is_empty() {
        payload["target"] = json!(target);
    }
    if msg_id != 0 {
        payload["messageId"] = json!(msg_id.to_string());
    }
    if ch_id != 0 {
        payload["channelId"] = json!(ch_id.to_string());
    }
    if ctx.guild_id != 0 {
        payload["guildId"] = json!(ctx.guild_id.to_string());
    }
    if user_id != 0 {
        payload["userId"] = json!(user_id.to_string());
    }
    Some(payload)
}

fn dispatch_message_slot_event(event: &str, arg: &str) {
    if let Some(mut payload) = slot_payload(arg, &crate::plugin_api::extensions::live_context()) {
        crate::plugin_api::extensions::add_click_modifiers(&mut payload);
        crate::bridge::dispatch_event(event, payload);
    }
}

fn on_message_slot_click(arg: &str) {
    dispatch_message_slot_event("equicord:extension-click", arg);
}

fn on_message_slot_left_click(arg: &str, _app: *mut c_void) {
    dispatch_message_slot_event("equicord:extension-click", arg);
}

fn on_message_slot_right_click(arg: &str, _app: *mut c_void) {
    dispatch_message_slot_event("equicord:extension-context", arg);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MessageId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChannelId(NonZeroU64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowClick {
    message: MessageId,
    channel: Option<ChannelId>,
}

impl RowClick {
    fn of_row(message: MessageId, channel: u64) -> RowClick {
        RowClick {
            message,
            channel: NonZeroU64::new(channel).map(ChannelId),
        }
    }

    fn words(self) -> [u64; 2] {
        [self.message.0, self.channel.map_or(0, |channel| channel.0.get())]
    }

    fn from_words([message, channel]: [u64; 2]) -> RowClick {
        RowClick::of_row(MessageId(message), channel)
    }
}

fn attach_row_click(g: &Gpui, div: gpui::Div, click: RowClick, handler: fn([u64; 2], *mut c_void)) -> gpui::Div {
    g.attach_left_click_ids(div, click.words(), handler)
}

const MESSAGE_CLICK: &str = "equicord:message-click";

pub(crate) fn on_message_click(words: [u64; 2]) -> u8 {
    let ([x, y], detail, modifiers) = gpui::LAST_PRESS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .unwrap_or_default();
    let data = json!({
        "messageId": words[0].to_string(),
        "channelId": words[1].to_string(),
        "event": {
            "type": "click",
            "clientX": x,
            "clientY": y,
            "button": 0,
            "detail": detail,
            "ctrlKey": modifiers & 1 != 0,
            "altKey": modifiers & 2 != 0,
            "shiftKey": modifiers & 4 != 0,
            "metaKey": modifiers & 8 != 0,
        },
    });
    let data = data.to_string();
    if crate::api::gateway::has_after(MESSAGE_CLICK) {
        crate::api::gateway::emit(MESSAGE_CLICK, &data);
    }
    match crate::api::gateway::local(MESSAGE_CLICK, data) {
        Some(crate::api::gateway::Verdict::Replace(data)) => serde_json::from_str::<serde_json::Value>(&data)
            .ok()
            .and_then(|data| data["flags"].as_u64())
            .unwrap_or(0) as u8,
        Some(crate::api::gateway::Verdict::Drop) => 3,
        _ => 0,
    }
}

fn on_toggle_collapsed_deleted(words: [u64; 2], app: *mut c_void) {
    crate::api::state::toggle_deleted_collapsed(RowClick::from_words(words).message.0);
    Gpui::notify_current_view(app);
}

fn on_edit_history_click(words: [u64; 2], _app: *mut c_void) {
    crate::bridge::dispatch_event(
        "equicord:extension-click",
        edit_history_payload(RowClick::from_words(words)),
    );
}

fn edit_history_payload(click: RowClick) -> serde_json::Value {
    let mut payload = json!({
        "slot": "message_edit_history",
        "owner": "MessageLogger",
        "id": "open-history-modal",
        "messageId": click.message.0.to_string(),
    });
    if let Some(channel) = click.channel {
        payload["channelId"] = json!(channel.0.to_string());
    }
    payload
}

/// Split a diff segment's text into word/whitespace runs so GPUI `flex_wrap: Wrap` wraps
/// multi-word edited messages naturally across lines while preserving exact spacing.
fn split_diff_chunks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if i > start {
                out.push(&text[start..i]);
            }
            out.push("\n");
            i += 1;
            start = i;
            continue;
        }
        if bytes[i] == b' ' || bytes[i] == b'\t' {
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            out.push(&text[start..i]);
            start = i;
            continue;
        }
        i += 1;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Build native GPUI inline edit history lines with exact Original Equicord `messageLogger.css`
/// diff colors (`#85e89d` added green, `#f47068` removed red, 80% brightness unchanged gray)
/// and a clickable `(edited)` marker opening `HistoryModal`.
fn render_edit_history_lines(g: &Gpui, lines: &[crate::api::state::EditHistoryLine], click: RowClick) -> gpui::Div {
    let mut col = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.width(1.0);
        style.px::<1>(style.layout.padding + 24, 72.0); // align with message body column
        style.px::<1>(style.layout.padding + 8, 16.0);
        style.px::<1>(style.layout.padding + 16, 2.0);
        style.px::<2>(style.layout.gap, 2.0);
    });
    for line in lines {
        let mut row = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.put(style.layout.flex_wrap, 1u8); // Wrap
            style.put(style.layout.align_items, 4u8); // Center
            style.px::<2>(style.layout.gap, 0.0);
        });
        for seg in &line.segments {
            // Exact colors from Original Equicord `messageLogger.css`:
            // .messagelogger-diff-added { color: #85e89d; } -> HSLA(135/360, 0.68, 0.72, 1.0)
            // .messagelogger-diff-removed { color: #f47068; } -> HSLA(3/360, 0.87, 0.68, 1.0)
            // .theme-dark .messagelogger-edited { filter: brightness(80%); } -> muted light gray
            let color = match seg.kind.as_str() {
                "added" => [0.375, 0.68, 0.72, 1.0],
                "removed" => [0.009, 0.87, 0.68, 1.0],
                _ => [0.59, 0.08, 0.72, 1.0],
            };
            for chunk in split_diff_chunks(&seg.text) {
                if chunk == "\n" {
                    let br = g.style(g.div(), |style| {
                        style.width(1.0);
                        style.px::<1>(style.layout.size + 8, 0.0);
                    });
                    row = g.child(row, br);
                    continue;
                }
                let span = g.text(chunk, 15.0, 400.0, color);
                row = g.child(row, span);
            }
        }
        if !line.suffix.is_empty() {
            let suffix_label = format!(" {}", line.suffix);
            let marker = g.style(g.flex(g.div()), |style| {
                style.px::<1>(style.layout.padding + 24, 2.0);
                style.px::<4>(style.layout.corner_radii, 3.0);
            });
            let marker = g.hover_background(marker, [0.0, 0.0, 1.0, 0.06]);
            let marker = attach_row_click(g, marker, click, on_edit_history_click);
            let marker = g.child(marker, g.text(&suffix_label, 12.0, 400.0, [0.61, 0.06, 0.56, 1.0]));
            row = g.child(row, marker);
        }
        col = g.child(col, row);
    }
    col
}

/// Wrap an `AnyElement` inside a collapsed 0x0 `overflow: Hidden` / `opacity: 0` `Div`
/// so GPUI retains ownership and drops its `Rc<ArenaCell>` cleanly instead of leaking it.
fn hidden_wrapper(g: &Gpui, orig: [u64; 4]) -> gpui::Div {
    let wrap = g.style(g.div(), |style| {
        style.px::<2>(style.layout.size, 0.0);
        style.px::<2>(style.layout.min_size, 0.0);
        style.put(style.layout.overflow, [2u8; 2]); // Hidden
        style.put(style.layout.opacity, 1u32);
        style.put(style.layout.opacity + 4, 0.0f32);
    });
    g.push_any(wrap, orig)
}

fn has_explicit_row_scope(entry: &crate::plugin_api::extensions::ExtensionEntry) -> bool {
    if !entry.target.trim().is_empty() {
        return true;
    }
    for key in ["messageId", "channelId", "authorId", "userId"] {
        if entry.meta[key].as_str().map(str::trim).is_some_and(|s| !s.is_empty()) {
            return true;
        }
    }
    crate::plugin_api::extensions::trailing_snowflake(&entry.id).is_some()
}

/// Determine whether a `message_decoration`, `message_accessory`, `nickname_icon`, or
/// `message_popover` entry applies to a specific rendered `MessageRow`.
///
/// `message_decoration`, `nickname_icon`, and `message_accessory` require explicit entity
/// scoping (`target`, `meta.messageId`, `meta.channelId`, `meta.authorId`/`userId`, or a
/// trailing snowflake ID) so unscoped global entries never spam every message row in chat.
fn entry_matches_row(
    entry: &crate::plugin_api::extensions::ExtensionEntry,
    row_msg_id: &str,
    row_ch_id: &str,
    row_author_id: &str,
) -> bool {
    let require_scope = matches!(
        entry.slot.as_str(),
        "message_decoration" | "nickname_icon" | "message_accessory"
    );
    if require_scope && !has_explicit_row_scope(entry) {
        return false;
    }
    if let Some(aid) = entry.meta["authorId"].as_str().map(str::trim).filter(|s| !s.is_empty())
        && (row_author_id.is_empty() || aid != row_author_id)
    {
        return false;
    }
    crate::plugin_api::extensions::entry_matches_context(entry, row_msg_id, row_ch_id, "", row_author_id)
}

fn truncate_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() > max_chars {
        let mut s: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        trimmed.to_owned()
    }
}

static ROW_BUTTON_IDS: Places<{ ROW_ID_SLOTS * MOST_ROW_BUTTONS }> = Places::new();

#[derive(Clone, Copy)]
struct SlotSize {
    box_size: f32,
    icon_size: f32,
    label_chars: usize,
}

const NICKNAME_ICON_SIZE: SlotSize = SlotSize {
    box_size: 20.0,
    icon_size: 14.0,
    label_chars: 18,
};
const DECORATION_SIZE: SlotSize = SlotSize {
    box_size: 22.0,
    icon_size: 14.0,
    label_chars: 18,
};
const ACCESSORY_SIZE: SlotSize = SlotSize {
    box_size: 24.0,
    icon_size: 16.0,
    label_chars: 24,
};

/// The id of the `control`-th button or switch across the extension nodes of row `row_slot`.
fn node_control_id(row_slot: usize, control: usize) -> Option<&'static str> {
    static IDS: Places<{ ROW_ID_SLOTS * MOST_NODE_CONTROLS }> = Places::new();
    if row_slot >= ROW_ID_SLOTS || control >= MOST_NODE_CONTROLS {
        return None;
    }
    IDS.get(row_slot * MOST_NODE_CONTROLS + control, || {
        format!("message_row\x1fnode\x1f{control}\x1f{row_slot}")
    })
}

fn row_button_id(kind: RowKind, index: usize, row_slot: usize) -> Option<&'static str> {
    if index >= kind.most() {
        return None;
    }
    if row_slot >= ROW_ID_SLOTS {
        return None;
    }
    ROW_BUTTON_IDS.get(row_slot * MOST_ROW_BUTTONS + kind.first_button() + index, || {
        format!("{}\x1f{index}\x1f{row_slot}", kind.slot())
    })
}

fn slot_button(
    g: &Gpui,
    parent: Div,
    kind: RowKind,
    index: usize,
    row: (usize, RowIds),
    entry: &ExtensionEntry,
    size: SlotSize,
) -> Div {
    let (row_slot, row) = row;
    let Some(id) = row_button_id(kind, index, row_slot) else {
        return parent;
    };
    slot_button_at(g, parent, id, kind, row, entry, size)
}

fn slot_button_at(
    g: &Gpui,
    parent: Div,
    id: &'static str,
    kind: RowKind,
    row: RowIds,
    entry: &ExtensionEntry,
    size: SlotSize,
) -> Div {
    let arg = slot_arg(kind, entry, row);
    let icon = g.valid_icon(&entry.meta);
    let has_label = entry.meta["label"]
        .as_str()
        .or_else(|| entry.meta["text"].as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let icon_only =
        entry.meta["iconOnly"].as_bool().unwrap_or(!has_label) && entry.meta["showLabel"].as_bool() != Some(true);
    if let (Some(icon_path), true) = (icon, icon_only) {
        let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
        let glyph = g.hover_icon(icon_path, size.icon_size, color, hover);
        let tooltip = short_label(entry, 32);
        let btn = g.slot_glyph_button_owned(id, &arg, &tooltip, glyph, size.box_size, 4.0, bg, on_message_slot_click);
        return g.child(parent, btn);
    }
    let label = short_label(entry, size.label_chars);
    let variant = Gpui::slot_button_variant(&entry.meta);
    g.button_for_icon_owned(parent, id, &arg, &label, variant, 0, icon, on_message_slot_click)
}

fn render_accessory_in(
    g: &Gpui,
    parent: Div,
    entry: &ExtensionEntry,
    row: RowIds,
    next_control: &dyn Fn() -> Option<&'static str>,
) -> Div {
    if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
        let rendered = crate::components::settings::tabs::plugins::render_message_accessory_node(
            g,
            entry,
            row.channel,
            row.message,
            next_control,
        );
        return g.child(parent, rendered);
    }
    let body_text = entry.meta["text"].as_str().map(str::trim).filter(|s| !s.is_empty());
    if let Some(raw_text) = body_text {
        // Render text-bearing accessories (Translate, Translate+, VoiceMessageTranscriber,
        // UnitConverter, ToneIndicators, ZipPreview, etc.) as clean inline muted subtext
        // with a small icon rather than a 24-char truncated Mana button.
        let mut display = truncate_text(raw_text, 240);
        if let Some(lbl) = entry.meta["label"]
            .as_str()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !raw_text.contains(*l))
            && lbl.chars().count() <= 40
            && !lbl.eq_ignore_ascii_case("Preview ZIP")
        {
            display = format!("{display} · {lbl}");
        }
        let mut sub = g.style(g.flex(g.div()), |style| {
            style.px::<1>(style.layout.padding, 2.0);
            style.px::<1>(style.layout.padding + 8, 6.0);
            style.px::<1>(style.layout.padding + 16, 2.0);
            style.px::<1>(style.layout.padding + 24, 4.0);
            style.px::<2>(style.layout.gap, 5.0);
            style.put(style.layout.align_items, 4u8); // Center
            style.px::<4>(style.layout.corner_radii, 4.0);
        });
        sub = g.hover_background(sub, [0.0, 0.0, 1.0, 0.06]);
        sub = g.attach_left_click_owned(
            sub,
            &slot_arg(RowKind::Accessory, entry, row),
            on_message_slot_left_click,
        );
        if let Some(icon_path) = g.valid_icon(&entry.meta) {
            let (color, hover, _) = Gpui::slot_icon_colors(&entry.meta);
            let glyph = g.hover_icon(icon_path, 14.0, color, hover);
            sub = g.child(sub, glyph);
        }
        let txt = g.style(g.text(&display, 12.5, 400.0, [0.65, 0.06, 0.72, 1.0]), |style| {
            style.flex_shrink(1.0);
            style.px::<1>(style.layout.min_size, 0.0);
        });
        sub = g.child(sub, txt);
        return g.child(parent, sub);
    }
    let Some(id) = next_control() else {
        return parent;
    };
    slot_button_at(g, parent, id, RowKind::Accessory, row, entry, ACCESSORY_SIZE)
}

fn short_label(entry: &ExtensionEntry, max_chars: usize) -> String {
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

fn decorations_in(
    g: &Gpui,
    mut parent: Div,
    decorations: &[ExtensionEntry],
    row: (usize, RowIds),
    next_control: &dyn Fn() -> Option<&'static str>,
) -> Div {
    for (index, entry) in decorations.iter().take(RowKind::Decoration.most()).enumerate() {
        if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
            let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
            let rendered = crate::components::settings::tabs::plugins::render_placed_extension_node(
                g,
                RowKind::Decoration.slot(),
                owner,
                id,
                &entry.meta["node"],
                next_control,
            );
            parent = g.child(parent, rendered);
            continue;
        }
        parent = slot_button(g, parent, RowKind::Decoration, index, row, entry, DECORATION_SIZE);
    }
    parent
}

thread_local! {
    static RENDERING_ROW: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

static HEADER_DECORATIONS: AtomicBool = AtomicBool::new(false);

struct HeaderDecorations {
    entries: Vec<ExtensionEntry>,
    row: RowIds,
}

fn header_decorations(channel: u64, message: u64, compact: bool) -> Option<HeaderDecorations> {
    if crate::api::state::message_override(message).is_some_and(|row| row.hidden) {
        return None;
    }
    let (message_str, channel_str) = (message.to_string(), channel.to_string());
    let author = crate::api::state::message_author(&channel_str, &message_str).unwrap_or_default();
    let [entries] = crate::plugin_api::extensions::visible_matching([RowKind::Decoration.slot()], |e| {
        super::message_accessories::is_factory(e) || entry_matches_row(e, &message_str, &channel_str, &author)
    });
    let entries = super::message_accessories::resolve_nodes_with(
        RowKind::Decoration.slot(),
        channel,
        message,
        entries,
        &json!({ "compact": compact }),
    );
    (!entries.is_empty()).then(|| HeaderDecorations {
        entries,
        row: RowIds {
            message,
            channel,
            author: author.parse().unwrap_or(0),
        },
    })
}

fn render_header_decorations(g: &Gpui, decorations: &HeaderDecorations) -> Div {
    let row_slot = decorations.row.message as usize % ROW_ID_SLOTS;
    let control = Cell::new(0);
    // Accessory controls count up from 0 in the same row, these count down from the top.
    let next = || {
        node_control_id(
            row_slot,
            (MOST_NODE_CONTROLS - 1).checked_sub(control.replace(control.get() + 1))?,
        )
    };
    let wrapper = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, 4.0);
        style.px::<1>(style.layout.padding + 24, 4.0);
        style.put(style.layout.align_items, 4u8);
    });
    decorations_in(g, wrapper, &decorations.entries, (row_slot, decorations.row), &next)
}

fn row_message_arc(row_self: *const u8) -> Option<*const u8> {
    if !is_plausible_ptr(row_self as usize) {
        return None;
    }
    // SAFETY: the row render hook holds this row, and install verifies the message field offset.
    let msg_arc = unsafe { *(row_self.add(ROW_MSG_ARC_OFFSET.load(Ordering::Relaxed)).cast::<usize>()) };
    is_plausible_ptr(msg_arc).then_some(msg_arc as *const u8)
}

fn rendered_message_content(row_self: *const u8) -> Option<String> {
    const ARC_HEADER: usize = 2 * size_of::<usize>();
    const MAX_CONTENT_BYTES: usize = 64 * 1024;
    let offset = MSG_CONTENT_OFFSET.load(Ordering::Relaxed);
    if offset == 0 {
        return None;
    }
    let message = row_message_arc(row_self)?;
    // SAFETY: the layout locator proves the content is the Arc<str> at this offset, and
    // the row keeps both the message and its content alive through the native render call.
    let [arc, len] = unsafe { message.add(offset).cast::<[usize; 2]>().read_unaligned() };
    if len == 0 {
        return Some(String::new());
    }
    if len > MAX_CONTENT_BYTES || !is_plausible_ptr(arc) {
        return None;
    }
    // SAFETY: the Arc<str> is live and the length comes from its fat pointer.
    let text = unsafe { std::slice::from_raw_parts((arc + ARC_HEADER) as *const u8, len) };
    std::str::from_utf8(text).ok().map(str::to_owned)
}

fn extract_row_ids(row_self: *const u8) -> (u64, u64) {
    let mut row_msg_id = 0u64;
    let mut row_ch_id = 0u64;
    if let Some(msg_ptr) = row_message_arc(row_self) {
        let id_off = MSG_ID_OFFSET.load(Ordering::Relaxed);
        // SAFETY: the layout locator found the two adjacent snowflake fields in this live Arc.
        let [cand_msg, cand_ch] = unsafe { msg_ptr.add(id_off).cast::<[u64; 2]>().read_unaligned() };
        if crate::plugin_api::extensions::is_snowflake(cand_msg) {
            row_msg_id = cand_msg;
        }
        if crate::plugin_api::extensions::is_snowflake(cand_ch) {
            row_ch_id = cand_ch;
        }
    }
    (row_msg_id, row_ch_id)
}

fn eq_message_row_pre(row_self: *const u8) -> bool {
    let (row_msg_id, row_ch_id) = extract_row_ids(row_self);
    remember_rendered(row_ch_id, row_msg_id);
    RENDERING_ROW.set((row_ch_id, row_msg_id));
    if row_msg_id == 0 {
        return false;
    }
    if let Some(ov) = crate::api::state::message_override(row_msg_id)
        && ov.deleted
        && !ov.highlight_hidden
        && ov.delete_style != "overlay"
    {
        crate::components::theme_engine::set_deleted_text_override(true);
        return true;
    }
    false
}

fn eq_message_row_post(out: *mut [u64; 4], row_self: *const u8, native_accessory_controls: Option<Rc<Cell<usize>>>) {
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: `out` holds the initialized 32-byte `AnyElement` written by `MessageRow::render`.
    let orig = unsafe { *out };
    if orig[0] == 0 {
        return;
    }
    // Extract this row's own message & channel snowflakes from `MessageRow` (`self + 0x7d0`).
    let (row_msg_id, row_ch_id) = extract_row_ids(row_self);
    remember_rendered(row_ch_id, row_msg_id);

    let msg_override = crate::api::state::message_override(row_msg_id);
    if let Some(ref ov) = msg_override {
        if ov.hidden {
            let g = Gpui;
            // Move `orig` into a zero-size hidden wrapper so GPUI drops its `Rc<ArenaCell>` cleanly.
            g.into_any(hidden_wrapper(&g, orig), out.cast());
            return;
        }
        if ov.deleted && ov.collapsed && !ov.collapsed_expanded {
            let g = Gpui;
            let mut bar = g.style(g.flex(g.div()), |style| {
                style.width(1.0);
                style.px::<1>(style.layout.padding + 24, 72.0);
                style.px::<1>(style.layout.padding, 4.0);
                style.px::<1>(style.layout.padding + 16, 4.0);
                style.px::<2>(style.layout.gap, 8.0);
                style.put(style.layout.align_items, 4u8);
            });
            bar = g.hover_background(bar, [0.0, 0.0, 1.0, 0.04]);
            bar = attach_row_click(
                &g,
                bar,
                RowClick::of_row(MessageId(row_msg_id), row_ch_id),
                on_toggle_collapsed_deleted,
            );
            bar = g.child(bar, g.text("1 deleted message", 13.0, 500.0, [0.0, 0.85, 0.61, 0.9]));
            bar = g.child(bar, g.text("— Show message", 13.0, 400.0, [0.61, 0.06, 0.62, 1.0]));
            let mut wrap = g.style(g.flex_col(g.flex(g.div())), |style| {
                style.width(1.0);
            });
            wrap = g.child(wrap, hidden_wrapper(&g, orig));
            wrap = g.child(wrap, bar);
            g.into_any(wrap, out.cast());
            return;
        }
    }

    let has_visual_override = msg_override.as_ref().is_some_and(|ov| {
        ov.hide_media
            || ov.media_removed
            || ov.content.is_some()
            || ov.embed_title.is_some()
            || ov.embed_description.is_some()
            || !ov.edit_lines.is_empty()
            || (ov.deleted && !ov.highlight_hidden && ov.delete_style == "overlay")
    });

    let clicks = row_msg_id != 0
        && row_ch_id != 0
        && (crate::api::gateway::has_before(MESSAGE_CLICK) || crate::api::gateway::has_after(MESSAGE_CLICK));
    if !has_visual_override
        && !clicks
        && !ROW_SLOTS
            .iter()
            .any(|slot| crate::plugin_api::extensions::has_visible_slot(slot))
    {
        return;
    }

    let row_msg_str = if row_msg_id != 0 {
        row_msg_id.to_string()
    } else {
        String::new()
    };
    let row_ch_str = if row_ch_id != 0 {
        row_ch_id.to_string()
    } else {
        String::new()
    };
    let row_author_str = if row_msg_id != 0 && row_ch_id != 0 {
        crate::api::state::message_author(&row_ch_str, &row_msg_str).unwrap_or_default()
    } else {
        String::new()
    };
    let row_author_id = row_author_str.parse::<u64>().unwrap_or(0);

    let [decorations, mut nickname_icons, registered_accessories, popovers] =
        crate::plugin_api::extensions::visible_matching(ROW_SLOTS, |e| {
            super::message_accessories::is_factory(e)
                || entry_matches_row(e, &row_msg_str, &row_ch_str, &row_author_str)
        });
    nickname_icons.retain(|e| !decorations.iter().any(|d| d.owner == e.owner && d.id == e.id));
    let decorations = if HEADER_DECORATIONS.load(Ordering::Acquire) {
        Vec::new()
    } else {
        super::message_accessories::resolve_nodes(RowKind::Decoration.slot(), row_ch_id, row_msg_id, decorations)
    };
    let mut registered_accessories = registered_accessories;
    if native_accessory_controls.is_some() {
        registered_accessories.retain(|entry| !super::message_accessories::is_factory(entry));
    }
    let mut accessory_children = Vec::new();
    for child in super::message_accessories::resolve(row_ch_id, row_msg_id, registered_accessories, || {
        msg_override
            .as_ref()
            .and_then(|row| row.content.clone())
            .or_else(|| rendered_message_content(row_self))
    }) {
        let index = accessory_index(accessory_children.len(), child.position);
        accessory_children.insert(index, child.entry);
    }
    let accessories: Vec<_> = accessory_children.into_iter().flatten().collect();
    if decorations.is_empty()
        && nickname_icons.is_empty()
        && accessories.is_empty()
        && popovers.is_empty()
        && !has_visual_override
        && !clicks
    {
        return;
    }

    let row_slot = if row_msg_id != 0 {
        (row_msg_id as usize) % ROW_ID_SLOTS
    } else {
        ROW_SEQ.fetch_add(1, Ordering::Relaxed) % ROW_ID_SLOTS
    };
    ROW_MSG_IDS[row_slot].store(row_msg_id, Ordering::Relaxed);
    ROW_CH_IDS[row_slot].store(row_ch_id, Ordering::Relaxed);
    let row_controls = native_accessory_controls.unwrap_or_else(|| Rc::new(Cell::new(0)));
    let next_control = || node_control_id(row_slot, row_controls.replace(row_controls.get() + 1));
    let row = RowIds {
        message: row_msg_id,
        channel: row_ch_id,
        author: row_author_id,
    };

    let g = Gpui;
    let is_overlay_deleted = msg_override
        .as_ref()
        .is_some_and(|ov| ov.deleted && !ov.highlight_hidden && ov.delete_style == "overlay");
    let has_flow_extras =
        !nickname_icons.is_empty() || !decorations.is_empty() || !accessories.is_empty() || has_visual_override;
    let mut outer = g.style(g.flex_col(g.flex(g.div())), |style| {
        style.width(1.0);
        if has_flow_extras {
            style.px::<2>(style.layout.gap, 2.0);
        }
        if is_overlay_deleted {
            // Exact `deleteStyleOverlay.css`: `hsl(var(--red-430-hsl, 0 85% 61%) / 15%)`
            style.background([0.0, 0.85, 0.61, 0.15]);
            style.px::<4>(style.layout.corner_radii, 4.0);
        }
    });
    if !popovers.is_empty() && row_msg_id != 0 {
        outer = g.attach_hover_id(outer, row_msg_id, &HOVERED_ROW_MSG_ID, on_row_hover_change);
    }
    if clicks {
        outer = g.attach_message_click(outer, [row_msg_id, row_ch_id]);
    }

    if !nickname_icons.is_empty() || !decorations.is_empty() {
        let right_aligned = nickname_icons.is_empty()
            && !decorations.is_empty()
            && decorations
                .iter()
                .all(|d| d.owner == "PinIcon" || d.meta["align"].as_str() == Some("right"));
        let mut strip = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.put(style.layout.flex_wrap, 1u8);
            style.px::<2>(style.layout.gap, 4.0);
            if right_aligned {
                style.px::<1>(style.layout.padding + 8, 12.0);
                style.put(style.layout.justify_content, 3u8); // FlexEnd (top-right, matching Stable PinIcon)
            } else {
                style.px::<1>(style.layout.padding + 24, 72.0); // align with message body column
            }
            style.put(style.layout.align_items, 4u8);
        });
        for (index, entry) in nickname_icons.iter().take(RowKind::NicknameIcon.most()).enumerate() {
            if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
                let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
                let rendered = crate::components::settings::tabs::plugins::render_placed_extension_node(
                    &g,
                    RowKind::NicknameIcon.slot(),
                    owner,
                    id,
                    &entry.meta["node"],
                    &next_control,
                );
                strip = g.child(strip, rendered);
                continue;
            }
            strip = slot_button(
                &g,
                strip,
                RowKind::NicknameIcon,
                index,
                (row_slot, row),
                entry,
                NICKNAME_ICON_SIZE,
            );
        }
        strip = decorations_in(&g, strip, &decorations, (row_slot, row), &next_control);
        outer = g.child(outer, strip);
    }

    if let Some(ref ov) = msg_override {
        if ov.hide_media || ov.media_removed {
            // Render a compact "Media Hidden" replacement card instead of the original media-bearing row.
            let mut card = g.style(g.flex(g.div()), |style| {
                style.width(1.0);
                style.px::<4>(style.layout.padding, 8.0);
                style.px::<1>(style.layout.padding + 24, 72.0);
                style.px::<2>(style.layout.gap, 8.0);
                style.put(style.layout.align_items, 4u8);
            });
            let text_card = g.card(2.0, 8.0, [0.64, 0.08, 0.16, 0.72], true);
            let text_card = g.child(
                text_card,
                g.text_block(
                    gpui::SharedString::new("Media Hidden"),
                    ov.content.as_deref().filter(|s| !s.is_empty()).map_or_else(
                        || gpui::SharedString::new("Attachments and embeds hidden locally by HideMedia."),
                        gpui::SharedString::owned,
                    ),
                ),
            );
            card = g.child(card, text_card);
            // Keep `orig` owned by a zero-size hidden wrapper so GPUI drops its `Rc<ArenaCell>`.
            outer = g.child(outer, hidden_wrapper(&g, orig));
            outer = g.child(outer, card);
        } else {
            outer = g.push_any(outer, orig);
            if !ov.edit_lines.is_empty() {
                outer = g.child(
                    outer,
                    render_edit_history_lines(&g, &ov.edit_lines, RowClick::of_row(MessageId(row_msg_id), row_ch_id)),
                );
            }
            if ov.content.is_some() || ov.embed_title.is_some() || ov.embed_description.is_some() {
                let title = ov
                    .embed_title
                    .as_deref()
                    .or(ov.embed_url.as_deref())
                    .unwrap_or("Updated Message");
                let body = ov.embed_description.as_deref().or(ov.content.as_deref()).unwrap_or("");
                let mut wrap = g.style(g.flex_col(g.flex(g.div())), |style| {
                    style.width(1.0);
                    style.px::<1>(style.layout.padding + 24, 72.0);
                    style.px::<1>(style.layout.padding + 16, 2.0);
                });
                let card = g.card(2.0, 8.0, [0.64, 0.08, 0.16, 0.72], true);
                let card = g.child(
                    card,
                    g.text_block(gpui::SharedString::owned(title), gpui::SharedString::owned(body)),
                );
                wrap = g.child(wrap, card);
                outer = g.child(outer, wrap);
            }
        }
    } else {
        outer = g.push_any(outer, orig);
    }

    if !accessories.is_empty() {
        let mut strip = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.put(style.layout.flex_wrap, 1u8);
            style.px::<2>(style.layout.gap, 6.0);
            style.px::<1>(style.layout.padding + 24, 72.0); // align with message body column
            style.px::<1>(style.layout.padding + 16, 2.0);
            style.put(style.layout.align_items, 4u8);
        });
        for entry in &accessories {
            strip = render_accessory_in(&g, strip, entry, row, &next_control);
        }
        outer = g.child(outer, strip);
    }

    // Render `equicord.ui.messagePopover` buttons ONLY on the single hovered message row as a
    // floating top-right dark pill beside Phoenix's native hover bar (zero unhovered clutter and
    // zero vertical layout shift).
    let popovers = if row_msg_id != 0 && HOVERED_ROW_MSG_ID.load(Ordering::Acquire) == row_msg_id {
        super::message_accessories::resolve_nodes(RowKind::Popover.slot(), row_ch_id, row_msg_id, popovers)
    } else {
        Vec::new()
    };
    if !popovers.is_empty() && !super::message_popover::buttons_in_hover_bar() {
        let no_quick_reacts = crate::api::settings_model::get_or("plugins.ShowAllMessageButtons.enabled", false)
            && crate::api::settings_model::get_or("plugins.ShowAllMessageButtons.noQuickReacts", true);
        let right_offset = if no_quick_reacts { 172.0 } else { 244.0 };
        let mut bar = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.position, 1u8); // Absolute
            style.px::<1>(style.layout.inset, 0.0); // top: keep strictly inside `outer` hover hitbox
            style.px::<1>(style.layout.inset + 8, right_offset); // right: clear of native hover bar
            style.px::<4>(style.layout.padding, 2.0);
            style.px::<2>(style.layout.gap, 2.0);
            style.put(style.layout.align_items, 4u8); // Center
            style.px::<4>(style.layout.corner_radii, 8.0);
            style.background([0.65, 0.07, 0.13, 0.98]);
            style.border();
        });
        bar = g.block_mouse(bar);
        for (index, entry) in popovers.iter().take(RowKind::Popover.most()).enumerate() {
            if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
                let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
                let rendered = crate::components::settings::tabs::plugins::render_placed_extension_node(
                    &g,
                    RowKind::Popover.slot(),
                    owner,
                    id,
                    &entry.meta["node"],
                    &next_control,
                );
                bar = g.child(bar, rendered);
                continue;
            }
            let mut arg = slot_arg(RowKind::Popover, entry, row);
            if !entry.target.is_empty() {
                arg.push('\x1f');
                arg.push_str(&entry.target);
            }
            let icon = g.valid_icon(&entry.meta);
            let show_label = entry.meta["showLabel"].as_bool().unwrap_or(false);
            if let (Some(icon_path), false) = (icon, show_label) {
                let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
                let glyph = g.hover_icon(icon_path, 16.0, color, hover);
                let btn = g.style(g.flex(g.div()), |style| {
                    style.px::<2>(style.layout.size, 28.0);
                    style.flex_shrink(0.0);
                    style.put(style.layout.align_items, 4u8); // Center
                    style.put(style.layout.justify_content, 4u8); // Center
                    style.px::<4>(style.layout.corner_radii, 6.0);
                    if let Some(bg) = bg {
                        style.background(bg);
                    }
                });
                let btn = g.hover_background(btn, [0.0, 0.0, 1.0, 0.10]);
                let btn = g.attach_left_click_owned(btn, &arg, on_message_slot_left_click);
                // Put right-click on a separate tight wrapper so `mouse_down_listeners`
                // on `btn` (left-click) is not overwritten.
                let wrap = g.attach_right_click_owned(
                    g.child(g.div(), g.child(btn, glyph)),
                    &arg,
                    on_message_slot_right_click,
                );
                bar = g.child(bar, wrap);
            } else {
                let Some(id) = row_button_id(RowKind::Popover, index, row_slot) else {
                    continue;
                };
                let label = short_label(entry, 16);
                let variant = Gpui::slot_button_variant(&entry.meta);
                let btn = g.button_for_icon_owned(g.div(), id, &arg, &label, variant, 0, icon, on_message_slot_click);
                let btn = g.attach_right_click_owned(btn, &arg, on_message_slot_right_click);
                bar = g.child(bar, btn);
            }
        }
        outer = g.deferred_overlay(outer, bar, None);
    }

    // SAFETY: `orig` was moved into `outer`; `into_any` writes the replacement `AnyElement` into `out`.
    g.into_any(outer, out.cast());
}

const POPOVER_BUTTON_SIZE: f32 = 28.0;
const POPOVER_ICON_SIZE: f32 = 20.0;
const POPOVER_BUTTON_RADIUS: f32 = 6.0;
const POPOVER_SEPARATOR_WIDTH: f32 = 9.0;
const POPOVER_ARROW_WIDTH: f32 = 24.0;
const POPOVER_MOST_VISIBLE: f32 = 10.0 * POPOVER_BUTTON_SIZE;
const POPOVER_SCROLL: &str = "message_popover_bar";
static POPOVER_SCROLLED_FOR: AtomicU64 = AtomicU64::new(0);
static POPOVER_VISIBLE: AtomicU32 = AtomicU32::new(0);
static POPOVER_HOVERED: AtomicU64 = AtomicU64::new(0);
static POPOVER_TOOLTIPS: Mutex<(u64, BTreeMap<u64, String>)> = Mutex::new((0, BTreeMap::new()));
const POPOVER_GLIDE_SECONDS: f32 = 0.3;

thread_local! {
    static POPOVER_GLIDE: Cell<Option<(f32, f32, Instant, f32)>> = const { Cell::new(None) };
}

#[cfg(any(target_arch = "x86_64", all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn append_hover_bar_buttons(bar: usize, message: u64) -> usize {
    if bar == 0
        || !gpui::is_ready()
        || !crate::plugin_api::extensions::is_snowflake(message)
        || !crate::plugin_api::extensions::has_visible_slot(RowKind::Popover.slot())
    {
        return bar;
    }
    let rendered = RENDERED_ROWS
        .lock()
        .ok()
        .map(|rows| rows[message as usize % ROW_ID_SLOTS])
        .filter(|&(_, id)| id == message)
        .map(|(channel, _)| channel);
    let channel = rendered.or_else(|| {
        let live = crate::plugin_api::extensions::live_context();
        (live.message_id == message && live.channel_id != 0).then_some(live.channel_id)
    });
    let Some(channel) = channel else { return bar };
    let (message_str, channel_str) = (message.to_string(), channel.to_string());
    let author = crate::api::state::message_author(&channel_str, &message_str).unwrap_or_default();
    let [popovers] = crate::plugin_api::extensions::visible_matching([RowKind::Popover.slot()], |e| {
        super::message_accessories::is_factory(e) || entry_matches_row(e, &message_str, &channel_str, &author)
    });
    let entries = super::message_accessories::resolve_nodes(RowKind::Popover.slot(), channel, message, popovers);
    if entries.is_empty() {
        return bar;
    }
    let row = RowIds {
        message,
        channel,
        author: author.parse().unwrap_or(0),
    };
    native_accessories::runtime::append_popover_buttons(bar, entries, row)
}

fn popover_bar(g: &Gpui, entries: &[ExtensionEntry], row: RowIds) -> Div {
    let mut track = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.align_items, 4u8);
        style.flex_shrink(0.0);
    });
    let mut width = 0.0;
    for entry in entries {
        if entry.meta["separator"].as_bool() == Some(true) {
            let rule = g.style(g.div(), |style| {
                style.px::<1>(style.layout.size, 1.0);
                style.px::<1>(style.layout.size + 8, 24.0);
                style.background([0.0, 0.0, 1.0, 0.12]);
            });
            let gap = g.style(g.div(), |style| {
                style.px::<1>(style.layout.padding + 8, 4.0);
                style.px::<1>(style.layout.padding + 24, 4.0);
                style.flex_shrink(0.0);
            });
            track = g.child(track, g.child(gap, rule));
            width += POPOVER_SEPARATOR_WIDTH;
        }
        let mut arg = slot_arg(RowKind::Popover, entry, row);
        if !entry.target.is_empty() {
            arg.push('\x1f');
            arg.push_str(&entry.target);
        }
        let Ok(id) = gpui::interned(&format!(
            "{}\x1f{}\x1f{}",
            RowKind::Popover.slot(),
            entry.owner,
            entry.id
        )) else {
            continue;
        };
        let disabled = entry.meta["disabled"].as_bool() == Some(true);
        let click = if disabled {
            ignore_popover_click
        } else {
            on_message_slot_click
        };
        let tooltip = entry.meta["tooltipText"]
            .as_str()
            .or_else(|| entry.meta["tooltip"].as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map_or_else(|| short_label(entry, 64), str::to_owned);
        let mut button = match g.valid_icon(&entry.meta) {
            Some(icon) => {
                let color = match (disabled, entry.meta["dangerous"].as_bool() == Some(true)) {
                    (true, _) => json!({ "color": "muted" }),
                    (false, true) => json!({ "color": "danger" }),
                    (false, false) => entry.meta.clone(),
                };
                let (color, hover, bg) = Gpui::slot_icon_colors(&color);
                let glyph = g.hover_icon(icon, POPOVER_ICON_SIZE, color, hover);
                width += POPOVER_BUTTON_SIZE;
                g.slot_glyph_button_owned(
                    id,
                    &arg,
                    &tooltip,
                    glyph,
                    POPOVER_BUTTON_SIZE,
                    POPOVER_BUTTON_RADIUS,
                    bg,
                    click,
                )
            }
            None => {
                let label = short_label(entry, 16);
                width += 24.0 + 7.0 * label.chars().count() as f32;
                let variant = Gpui::slot_button_variant(&entry.meta);
                g.button_for_icon_owned(g.div(), id, &arg, &label, variant, 0, None, click)
            }
        };
        if disabled {
            button = g.style(button, |style| {
                style.put(style.layout.opacity, 1u32);
                style.put(style.layout.opacity + 4, 0.5f32);
            });
        } else {
            button = g.attach_right_click_owned(g.child(g.div(), button), &arg, on_message_slot_right_click);
        }
        if entry.meta["tooltipEvents"].as_bool() == Some(true) {
            let key = fnv1a_64(FNV1A_64_OFFSET, id.as_bytes());
            let mut tooltips = POPOVER_TOOLTIPS.lock().unwrap_or_else(|error| error.into_inner());
            tooltips.1.insert(key, arg);
            drop(tooltips);
            button = g.attach_hover_id(button, key, &POPOVER_HOVERED, on_popover_tooltip);
        }
        track = g.child(track, button);
    }
    let visible = width.min(POPOVER_MOST_VISIBLE);
    let overflow = width - visible;
    let scroller = g.scroll_box(
        POPOVER_SCROLL,
        None,
        None,
        Some(visible),
        false,
        g.child(g.div(), track),
    );
    let scroller = g.style(scroller, |style| style.put(style.layout.overflow, [3u8, 2u8]));
    if overflow <= 0.0 {
        return scroller;
    }
    POPOVER_VISIBLE.store(visible.to_bits(), Ordering::Relaxed);
    let scale = gpui::zoom();
    let low = -overflow * scale;
    let offset = g.scroll_x(POPOVER_SCROLL, |x| {
        if POPOVER_SCROLLED_FOR.swap(row.message, Ordering::Relaxed) != row.message {
            *x = low;
            POPOVER_GLIDE.take();
        }
        // A wheel scroll moves the offset away from the last glided value and ends the glide.
        if let Some((from, step, started, last)) = POPOVER_GLIDE.take()
            && (*x - last).abs() < 0.5
        {
            let running;
            (*x, running) = popover_glide(from, step, low, started.elapsed().as_secs_f32());
            if running {
                POPOVER_GLIDE.set(Some((from, step, started, *x)));
                request_redraw();
            }
        }
        *x = x.clamp(low, 0.0);
        *x / scale
    });
    let mut bar = g.style(g.flex(g.div()), |style| style.put(style.layout.align_items, 4u8));
    bar = g.child(bar, scroller);
    let Some(offset) = offset else { return bar };
    for (direction, icon, side, shown) in [
        ("left", "icons/ChevronSmallLeft.svg", 24, offset < -0.5),
        ("right", "icons/ChevronSmallRight.svg", 8, offset > 0.5 - overflow),
    ] {
        if !shown {
            continue;
        }
        let arrow = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 0.0);
            style.px::<1>(style.layout.inset + side, 0.0);
            style.px::<1>(style.layout.size, POPOVER_ARROW_WIDTH);
            style.px::<1>(style.layout.size + 8, POPOVER_BUTTON_SIZE);
            style.put(style.layout.align_items, 4u8);
            style.put(style.layout.justify_content, 4u8);
            style.background([0.62, 0.07, 0.16, 1.0]);
        });
        let (color, hover, _) = Gpui::slot_icon_colors(&serde_json::Value::Null);
        let arrow = g.child(arrow, g.hover_icon(icon, POPOVER_ICON_SIZE, color, hover));
        bar = g.child(
            bar,
            g.attach_left_click(g.block_mouse(arrow), direction, on_popover_scroll),
        );
    }
    bar
}

fn ignore_popover_click(_: &str) {}

fn on_popover_scroll(direction: &'static str, app: *mut c_void) {
    let visible = f32::from_bits(POPOVER_VISIBLE.load(Ordering::Relaxed));
    let step = if direction == "left" { 0.75 } else { -0.75 } * visible * gpui::zoom();
    if let Some(x) = Gpui.scroll_x(POPOVER_SCROLL, |x| *x) {
        POPOVER_GLIDE.set(Some((x, step, Instant::now(), x)));
    }
    redraw_accessories(app);
}

fn popover_glide(from: f32, step: f32, low: f32, elapsed: f32) -> (f32, bool) {
    let to = (from + step).clamp(low, 0.0);
    let progress = (elapsed / POPOVER_GLIDE_SECONDS).clamp(0.0, 1.0);
    (from + (to - from) * (1.0 - (1.0 - progress).powi(3)), progress < 1.0)
}

fn on_popover_tooltip(key: u64, entered: bool, _app: *mut c_void) {
    let mut tooltips = POPOVER_TOOLTIPS.lock().unwrap_or_else(|error| error.into_inner());
    let (shown, args) = &mut *tooltips;
    // A move straight from one button to the next can enter the next one before it leaves the first.
    let hide = (*shown != 0 && (entered || *shown == key)).then(|| std::mem::take(shown));
    if entered {
        *shown = key;
    }
    let events: Vec<_> = [(hide, false), (entered.then_some(key), true)]
        .into_iter()
        .filter_map(|(key, shown)| Some((args.get(&key?)?.clone(), shown)))
        .collect();
    drop(tooltips);
    let context = crate::plugin_api::extensions::live_context();
    for (arg, shown) in events {
        if let Some(mut payload) = slot_payload(&arg, &context) {
            payload["shown"] = json!(shown);
            crate::bridge::dispatch_event("equicord:extension-tooltip", payload);
        }
    }
}

struct RowRenderGuard(bool);

impl Drop for RowRenderGuard {
    fn drop(&mut self) {
        RENDERING_ROW.set((0, 0));
        if self.0 {
            crate::components::theme_engine::set_deleted_text_override(false);
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn eq_message_row_render_wrapper(
    out: *mut [u64; 4],
    args: *const [usize; 8],
    stack: *const [usize; STACK_ARGUMENTS],
) {
    let saved = unsafe { *args };
    let stack = unsafe { *stack };
    let row_self = saved[0] as *const u8;
    let did_override = eq_message_row_pre(row_self);
    let override_guard = RowRenderGuard(did_override);
    let tramp = MESSAGE_ROW_TRAMP.load(Ordering::Acquire);
    // SAFETY: `tramp` is Phoenix's `MessageRow::render` (`x0..x7`, at most `STACK_ARGUMENTS` stack
    // words, `x8` sret). The call keeps a CFI frame, so unwinds drop `override_guard` cleanly.
    let render = || unsafe { eq_message_row_call(tramp, out.cast(), &saved, &stack) };
    let (_, native_placed) = native_accessories::during_row(row_self, render);
    drop(override_guard);
    eq_message_row_post(out, row_self, native_placed);
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_message_row_entry();
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_message_row_call(
        target: usize,
        out: *mut u8,
        args: *const [usize; 8],
        stack: *const [usize; STACK_ARGUMENTS],
    ) -> usize;
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {entry}",
    ".p2align 2",
    "{entry}:",
    "    .cfi_startproc",
    "    stp x29, x30, [sp, #-80]!",
    "    .cfi_def_cfa_offset 80",
    "    .cfi_offset x29, -80",
    "    .cfi_offset x30, -72",
    "    mov x29, sp",
    "    .cfi_def_cfa_register x29",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    mov x0, x8",
    "    add x1, sp, #16",
    "    add x2, sp, #80",
    "    bl {wrapper}",
    "    ldp x29, x30, [sp], #80",
    "    .cfi_def_cfa sp, 0",
    "    .cfi_restore x30",
    "    .cfi_restore x29",
    "    ret",
    "    .cfi_endproc",
    ".globl {call}",
    ".p2align 2",
    "{call}:",
    "    .cfi_startproc",
    "    stp x29, x30, [sp, #-16]!",
    "    .cfi_def_cfa_offset 16",
    "    .cfi_offset x29, -16",
    "    .cfi_offset x30, -8",
    "    mov x29, sp",
    "    .cfi_def_cfa_register x29",
    "    ldp x9, x10, [x3]",
    "    stp x9, x10, [sp, #-16]!",
    "    mov x16, x0",
    "    mov x8, x1",
    "    mov x17, x2",
    "    ldp x0, x1, [x17]",
    "    ldp x2, x3, [x17, #16]",
    "    ldp x4, x5, [x17, #32]",
    "    ldp x6, x7, [x17, #48]",
    "    blr x16",
    "    mov sp, x29",
    "    ldp x29, x30, [sp], #16",
    "    .cfi_def_cfa sp, 0",
    "    .cfi_restore x30",
    "    .cfi_restore x29",
    "    ret",
    "    .cfi_endproc",
    entry = sym eq_message_row_entry,
    call = sym eq_message_row_call,
    wrapper = sym eq_message_row_render_wrapper,
);

const ARGUMENTS: usize = 10;
const STACK_ARGUMENTS: usize = 2;
const THEME_ARGUMENTS: usize = 3;

fn render_argument_count(image: &Image, target: usize) -> Result<usize, crate::utils::arguments::Refusal> {
    use crate::utils::arguments::{Refusal, forwards};
    match forwards(image, target, ARGUMENTS) {
        Ok(()) => Ok(ARGUMENTS),
        Err(Refusal::Fewer { .. }) => Ok(9),
        Err(err) => Err(err),
    }
}

#[cfg(target_arch = "x86_64")]
macro_rules! render_detour {
    ($name:ident, $($arg:ident: $ty:ty),+) => {
        #[allow(clippy::too_many_arguments)]
        extern "C-unwind" fn $name(out: *mut [u64; 4], row_self: *const u8, $($arg: $ty),+) -> *mut [u64; 4] {
            type Render = extern "C-unwind" fn(*mut [u64; 4], *const u8, $($ty),+) -> *mut [u64; 4];
            // SAFETY: the matching trampoline is set before this entry is patched.
            let original: Render = unsafe { core::mem::transmute(MESSAGE_ROW_TRAMP.load(Ordering::Acquire)) };
            let override_guard = RowRenderGuard(eq_message_row_pre(row_self));
            let (ret, native_placed) = native_accessories::during_row(row_self, || original(out, row_self, $($arg),+));
            drop(override_guard);
            eq_message_row_post(out, row_self, native_placed);
            ret
        }
    };
}

#[cfg(target_arch = "x86_64")]
render_detour!(render_nine, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize);
#[cfg(target_arch = "x86_64")]
render_detour!(render_ten, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize);

fn hookable(image: &Image, target: usize) -> Result<(), String> {
    use crate::utils::arguments::{Refusal, forwards};
    if image.arm64 {
        return match forwards(image, target, 8 + STACK_ARGUMENTS) {
            Ok(()) | Err(Refusal::Fewer { .. }) => Ok(()),
            Err(refusal) => Err(refusal.describe("message_row: MessageRow::render")),
        };
    }
    render_argument_count(image, target)
        .map(|_| ())
        .map_err(|refusal| refusal.describe("message_row: MessageRow::render"))
}

pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let target = match locate_message_row_render(image) {
        Ok(t) => t,
        Err(err) => return format!("message_row: {err}"),
    };
    match locate_row_fields(image, target) {
        Ok(fields) => {
            ROW_MSG_ARC_OFFSET.store(fields.message, Ordering::Relaxed);
            MSG_ID_OFFSET.store(fields.id, Ordering::Relaxed);
            if let Ok(offset) = locate_row_content_offset(image, target, fields) {
                MSG_CONTENT_OFFSET.store(offset, Ordering::Relaxed);
            }
        }
        Err(err) => return format!("message_row: {err}"),
    }
    if let Err(refusal) = hookable(image, target) {
        return refusal;
    }
    #[cfg(target_arch = "aarch64")]
    let entry = eq_message_row_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let entry = if render_argument_count(image, target).ok() == Some(10) {
        render_ten as *const () as usize
    } else {
        render_nine as *const () as usize
    };
    // SAFETY: `target` is Phoenix's `MessageRow::render` (sret `AnyElement`, at most two stack words on
    // arm64, at most ten arguments on x86_64, checked above); the entry forwards every argument.
    let hook = match unsafe { Hook::install(target, entry, &MESSAGE_ROW_TRAMP) } {
        Ok(h) => h,
        Err(err) => return format!("message_row: hook install failed at {target:#x}: {err}"),
    };
    std::mem::forget(hook);
    let mut msg = format!("message_row: hooked MessageRow::render at {:#x}", target - image.base);
    match native_accessories::install(image) {
        Ok(()) => {
            msg.push_str(" (+ native accessories)");
            match header::install(image) {
                Ok(()) => msg.push_str(" (+ header decorations)"),
                Err(err) => msg.push_str(&format!(" (+ header decorations unavailable: {err})")),
            }
        }
        Err(err) => msg.push_str(&format!(" (+ native accessories unavailable: {err})")),
    }
    let theme = locate_message_row_theme_resolve(image, target).ok().filter(|theme_t| {
        image.arm64 || crate::utils::arguments::forwards(image, theme_t.addr, THEME_ARGUMENTS).is_ok()
    });
    if let Some(theme_t) = theme {
        ROW_THEME_PALETTE_OFF.store(theme_t.palette_off, Ordering::Relaxed);
        ROW_THEME_SECONDARY_OFF.store(theme_t.secondary_off, Ordering::Relaxed);
        ROW_THEME_FLAG1_OFF.store(theme_t.flag1_off, Ordering::Relaxed);
        ROW_THEME_FLAG2_OFF.store(theme_t.flag2_off, Ordering::Relaxed);
        ROW_THEME_SIZE.store(theme_t.rcbox_size, Ordering::Relaxed);
        // SAFETY: `theme_t.addr` takes `(&Rc<MessageRowTheme>, u8, u8)` in the first three argument registers and returns the `Rc`.
        if let Ok(th) = unsafe {
            Hook::install(
                theme_t.addr,
                eq_message_row_theme_detour as *const () as usize,
                &ROW_THEME_TRAMP,
            )
        } {
            std::mem::forget(th);
            msg.push_str(&format!(
                " (+ theme_resolve={:#x}, pal=+{:#x}, flag=+{:#x})",
                theme_t.addr - image.base,
                theme_t.palette_off,
                theme_t.flag1_off
            ));
        }
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    #[test]
    fn popover_glide_eases_out_and_stops_at_both_ends() {
        assert_eq!(popover_glide(-100.0, 60.0, -300.0, 0.0), (-100.0, true));
        let (half, running) = popover_glide(-100.0, 60.0, -300.0, POPOVER_GLIDE_SECONDS / 2.0);
        assert!(running && half > -70.0 && half < -40.0);
        assert_eq!(
            popover_glide(-100.0, 60.0, -300.0, POPOVER_GLIDE_SECONDS),
            (-40.0, false)
        );
        assert_eq!(popover_glide(-20.0, 60.0, -300.0, 1.0), (0.0, false));
        assert_eq!(popover_glide(-280.0, -60.0, -300.0, 1.0), (-300.0, false));
    }

    #[test]
    fn a_slot_click_names_its_own_message_when_two_rows_share_a_slot() {
        let row = |message| RowIds {
            message,
            channel: 7,
            author: 390_884_143_749_136_386,
        };
        let entry = entry("message_decoration", "", "pin", serde_json::Value::Null);
        let first = slot_arg(RowKind::Decoration, &entry, row(5));
        assert_eq!(5 % ROW_ID_SLOTS, 1029 % ROW_ID_SLOTS);
        ROW_MSG_IDS[5].store(1029, Ordering::Relaxed);
        let live = crate::plugin_api::extensions::LiveUiContext::default();
        let payload = slot_payload(&first, &live).unwrap();
        assert_eq!(payload["messageId"], "5");
        assert_eq!(payload["channelId"], "7");
        assert_eq!(payload["userId"], "390884143749136386");
        assert_eq!(payload["owner"], "TestPlugin");
        assert!(payload.get("target").is_none());
        let mut popover = slot_arg(RowKind::Popover, &entry, row(5));
        popover.push_str("\x1fnobody");
        assert_eq!(slot_payload(&popover, &live).unwrap()["target"], "nobody");
        assert_eq!(
            slot_payload("message_decoration\x1fTestPlugin\x1fpin\x1f5", &live),
            None
        );
    }

    #[test]
    fn a_message_row_has_a_place_for_every_control_below_the_cap() {
        assert!((0..MOST_NODE_CONTROLS).all(|control| node_control_id(0, control).is_some()));
        assert!((0..MOST_NODE_CONTROLS).all(|control| node_control_id(ROW_ID_SLOTS - 1, control).is_some()));
        assert_eq!(node_control_id(0, MOST_NODE_CONTROLS), None);
        assert_eq!(node_control_id(ROW_ID_SLOTS, 0), None);
    }

    #[test]
    fn a_songlink_node_with_21_buttons_per_song_for_three_songs_fits_one_row() {
        let button = serde_json::json!({ "type": "button", "label": "nobody", "action": "open" });
        let card = serde_json::json!({ "type": "card", "children": [{ "type": "row", "children": vec![button; 21] }] });
        let node = serde_json::json!({ "type": "stack", "children": [card.clone(), card.clone(), card] });
        fn controls(node: &serde_json::Value) -> usize {
            let own = usize::from(matches!(node["type"].as_str(), Some("button" | "switch")));
            own + node["children"]
                .as_array()
                .into_iter()
                .flatten()
                .map(controls)
                .sum::<usize>()
        }
        let count = controls(&node);
        assert_eq!(count, 63);
        assert!((0..count).all(|control| node_control_id(5, control).is_some()));
    }

    #[test]
    fn every_row_button_has_one_id_of_its_own() {
        let mut seen = std::collections::HashSet::new();
        for (at, kind) in ROW_KINDS.into_iter().enumerate() {
            assert_eq!(kind as usize, at, "ROW_KINDS follows the declaration order");
            for index in 0..kind.most() {
                for row_slot in [0, 5, ROW_ID_SLOTS - 1] {
                    let id = row_button_id(kind, index, row_slot).unwrap();
                    assert!(core::ptr::eq(id, row_button_id(kind, index, row_slot).unwrap()));
                    assert!(seen.insert(id), "{id} was given twice");
                }
            }
            assert_eq!(row_button_id(kind, kind.most(), 0), None);
        }
        assert_eq!(row_button_id(RowKind::Popover, 0, ROW_ID_SLOTS), None);
        assert_eq!(
            row_button_id(RowKind::NicknameIcon, 3, 5),
            Some("nickname_icon\x1f3\x1f5")
        );
    }

    fn entry(slot: &str, target: &str, id: &str, meta: serde_json::Value) -> ExtensionEntry {
        ExtensionEntry {
            slot: slot.to_owned(),
            target: target.to_owned(),
            id: id.to_owned(),
            owner: "TestPlugin".to_owned(),
            meta,
            hidden: false,
        }
    }

    #[test]
    fn a_row_click_comes_back_from_its_listener_words_unchanged() {
        let with_channel = RowClick {
            message: MessageId(1234),
            channel: NonZeroU64::new(5678).map(ChannelId),
        };
        assert_eq!(with_channel.words(), [1234, 5678]);
        assert_eq!(RowClick::from_words([1234, 5678]), with_channel);
        let without_channel = RowClick {
            message: MessageId(1234),
            channel: None,
        };
        assert_eq!(without_channel.words(), [1234, 0]);
        assert_eq!(RowClick::from_words([1234, 0]), without_channel);
    }

    #[test]
    fn edit_history_click_names_the_message_and_its_channel() {
        assert_eq!(
            edit_history_payload(RowClick::of_row(MessageId(1234), 5678)),
            json!({
                "slot": "message_edit_history",
                "owner": "MessageLogger",
                "id": "open-history-modal",
                "messageId": "1234",
                "channelId": "5678",
            })
        );
        assert_eq!(
            edit_history_payload(RowClick::of_row(MessageId(1234), 0)),
            json!({
                "slot": "message_edit_history",
                "owner": "MessageLogger",
                "id": "open-history-modal",
                "messageId": "1234",
            })
        );
        assert_eq!(
            edit_history_payload(RowClick::of_row(MessageId(1_300_000_000_000_000_001), 0)),
            json!({
                "slot": "message_edit_history",
                "owner": "MessageLogger",
                "id": "open-history-modal",
                "messageId": "1300000000000000001",
            })
        );
        assert_eq!(
            edit_history_payload(RowClick::of_row(
                MessageId(1_300_000_000_000_000_001),
                1_300_000_000_000_000_003
            )),
            json!({
                "slot": "message_edit_history",
                "owner": "MessageLogger",
                "id": "open-history-modal",
                "messageId": "1300000000000000001",
                "channelId": "1300000000000000003",
            })
        );
    }

    #[test]
    fn filters_message_row_entries_by_target_and_snowflake() {
        let m1 = "123456789012345678";
        let m2 = "987654321098765432";
        let ch = "222222222222222222";
        let author = "333333333333333333";

        // Unscoped global decorations/nickname_icons/accessories MUST NOT spam every message row
        let global_dec = entry("message_decoration", "", "pin-icon", json!({}));
        assert!(!entry_matches_row(&global_dec, m1, ch, author));
        assert!(!entry_matches_row(&global_dec, m2, ch, author));

        let global_nick = entry("nickname_icon", "", "platform", json!({}));
        assert!(!entry_matches_row(&global_nick, m1, ch, author));

        let global_acc = entry("message_accessory", "", "global-spam", json!({}));
        assert!(!entry_matches_row(&global_acc, m1, ch, author));

        // Unscoped `message_popover` buttons still appear on hovered message rows
        let global_pop = entry("message_popover", "", "view-raw", json!({}));
        assert!(entry_matches_row(&global_pop, m1, ch, author));

        // Explicit meta.authorId matches ONLY that author's rows
        let author_scoped = entry("nickname_icon", "", "platform", json!({ "authorId": author }));
        assert!(entry_matches_row(&author_scoped, m1, ch, author));
        assert!(!entry_matches_row(&author_scoped, m1, ch, "444444444444444444"));

        // Explicit target=messageId matches ONLY that message row
        let targeted = entry("message_accessory", m1, "zip-preview", json!({}));
        assert!(entry_matches_row(&targeted, m1, ch, author));
        assert!(!entry_matches_row(&targeted, m2, ch, author));

        // Trailing snowflake in id (e.g. `songlink-<msgId>`) matches ONLY that message row
        let id_scoped = entry("message_accessory", "", &format!("songlink-{m1}"), json!({}));
        assert!(entry_matches_row(&id_scoped, m1, ch, author));
        assert!(!entry_matches_row(&id_scoped, m2, ch, author));

        // Explicit target=authorId (`nickname_icon`) matches ONLY that author's rows
        let nick = entry("nickname_icon", author, "owner-crown", json!({}));
        assert!(entry_matches_row(&nick, m1, ch, author));
        assert!(!entry_matches_row(&nick, m1, ch, "444444444444444444"));

        // Explicit meta.messageId matches ONLY that message row
        let meta_scoped = entry("message_accessory", "", "custom", json!({ "messageId": m2 }));
        assert!(!entry_matches_row(&meta_scoped, m1, ch, author));
        assert!(entry_matches_row(&meta_scoped, m2, ch, author));

        // Explicit target=channelId matches messages in that channel only
        let ch_scoped = entry("message_accessory", ch, "phantom", json!({}));
        assert!(entry_matches_row(&ch_scoped, m1, ch, author));
        assert!(!entry_matches_row(&ch_scoped, m1, "555555555555555555", author));
    }

    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn locates_native_accessory_builder_after_sticker_render() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let row = locate_message_row_render(&image).expect("message row");
        let builder = native_accessories::locate(&image, row).expect("message accessory builder");
        assert!(matches!(builder.arguments, 6 | 7 | 12), "{builder:?}");
        let label =
            native_accessories::locate_sticker_label(&image, builder).expect("native sticker accessibility label");
        assert!(label.call_site > builder.target);
    }

    #[test]
    fn accessory_positions_follow_splice_order_across_existing_children() {
        let mut order = vec!["attachment", "embed", "sticker"];
        for (name, position) in [
            ("append", None),
            ("first", Some(0.0)),
            ("before-last", Some(-1.0)),
            ("after-attachment", Some(2.0)),
            ("last", Some(99.0)),
        ] {
            order.insert(accessory_index(order.len(), position), name);
        }
        assert_eq!(
            order,
            [
                "first",
                "attachment",
                "after-attachment",
                "embed",
                "sticker",
                "before-last",
                "append",
                "last"
            ],
        );
    }

    #[test]
    fn an_empty_accessory_counts_for_subsequent_positions() {
        let mut children = vec![Some("attachment"), Some("embed")];
        for (position, child) in [(0.0, None), (1.0, Some("first")), (3.0, Some("second"))] {
            children.insert(accessory_index(children.len(), Some(position)), child);
        }
        assert_eq!(
            children.into_iter().flatten().collect::<Vec<_>>(),
            ["first", "attachment", "second", "embed"],
        );
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn the_arm64_row_call_passes_eight_registers_two_stack_words_and_the_sret() {
        #[repr(C)]
        struct Big([usize; 5]);

        #[allow(clippy::too_many_arguments)]
        extern "C-unwind" fn render(
            a0: usize,
            a1: usize,
            a2: usize,
            a3: usize,
            a4: usize,
            a5: usize,
            a6: usize,
            a7: usize,
            s0: usize,
            s1: usize,
        ) -> Big {
            Big([a0 + a7, a1 + a6, a2 + a5, a3 + a4, s0 * 10 + s1])
        }

        let mut out = std::mem::MaybeUninit::<Big>::uninit();
        // SAFETY: `render` takes eight register arguments and two stack words and fills `out` through x8.
        let out = unsafe {
            eq_message_row_call(
                render as *const () as usize,
                out.as_mut_ptr().cast(),
                &[1, 2, 3, 4, 5, 6, 7, 8],
                &[3, 4],
            );
            out.assume_init()
        };
        assert_eq!(out.0, [9, 9, 9, 9, 34]);
    }

    #[test]
    fn locates_message_row_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate_message_row_render(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let fields = locate_row_fields(&image, target).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "message_row");
            pins.address("render", target);
            pins.pin("message_offset", Offset(fields.message));
            pins.pin("id_offset", Offset(fields.id));
            assert_eq!(hookable(&image, target), Ok(()), "{variable}");
            locate_row_content_offset(&image, target, fields).unwrap_or_else(|err| panic!("{variable}: {err}"));
        }
    }

    #[test]
    fn locates_message_row_theme() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate_message_row_render(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let found = locate_message_row_theme_resolve(&image, target).ok();
            let mut pins = Pins::open(&image, "message_row_theme");
            pins.pin("with_flags", found.map(|theme| Address(theme.addr - image.base)));
            pins.pin("palette_offset", found.map(|theme| Offset(theme.palette_off)));
            pins.pin("flag_offset", found.map(|theme| Offset(theme.flag1_off)));
            if image.arm64 {
                pins.pin("rcbox_size", found.map(|theme| Size(theme.rcbox_size)));
            }
            let Some(theme) = found.filter(|_| !image.arm64) else {
                continue;
            };
            assert_eq!(
                crate::utils::arguments::forwards(&image, theme.addr, THEME_ARGUMENTS),
                Ok(()),
                "{variable}"
            );
            let (from, to) = image.function_bounds(theme.addr).unwrap();
            let decode = |start: usize, end: usize| -> Vec<Instruction> {
                Decoder::with_ip(
                    64,
                    image.read(start, end - start).unwrap(),
                    start as u64,
                    DecoderOptions::NONE,
                )
                .into_iter()
                .collect()
            };
            let allocates_the_box = decode(from, to)
                .iter()
                .filter_map(|ins| gpui::call_target(&image, ins))
                .filter_map(|callee| image.function_bounds(callee))
                .any(|(start, end)| {
                    decode(start, end).iter().any(|ins| {
                        ins.mnemonic() == Mnemonic::Mov
                            && ins.op1_kind() == OpKind::Immediate32
                            && ins.immediate(1) == ROW_THEME_RCBOX_SIZE as u64
                    })
                });
            assert!(
                allocates_the_box,
                "{variable}: no callee allocates a {ROW_THEME_RCBOX_SIZE:#x} byte RcBox"
            );
        }
    }
}
