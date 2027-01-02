//! `equicord.ui.serverList` in the guild rail. Items go under Home (`position: "above"`) through the
//! rail's item renderer, the only function that loads `"rail-home"`, and over "Add a Server"
//! (`position: "below"`) through the only function that loads `"rail-add-menu"`.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::json;

use crate::components::gpui::{self, Gpui, SharedString};
use crate::components::plugin_modal::{RED, parse_color};
use crate::utils::arguments;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::arm64::Addressing;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Image, Slots, Survivors};
use crate::utils::ops::{self, Cond, Flags, Op, Reg, Target};

static ITEM_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ADD_TRAMP: AtomicUsize = AtomicUsize::new(0);

const ITEM_ARGUMENTS: usize = 8;
const ADD_ARGUMENTS: usize = 6;

const STATE: &[u8] = b"components/virtual_list/state.rs";
const BORROW: usize = 0x10;
const VALUE: usize = 0x18;
const ITEM: usize = 16;
const TAG: usize = 8;
const RAIL_ITEM: usize = 16;
const RAIL_VIEW: &[u8] = b"discord-desktop-guild-rail-view/src/native.rs";
const BADGE_METRICS: &[u8] = b"components/badge_metrics.rs";
const FACE_GROUP: &str = "equicord-server-list-face";
const SLOT: &str = "server_list";
const ADD_SERVER_KIND: u32 = 0xc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    Above,
    In,
    Below,
}

impl Position {
    const ALL: [Position; 3] = [Position::Above, Position::In, Position::Below];

    fn of(entry: &crate::plugin_api::extensions::ExtensionEntry) -> Option<Position> {
        match entry.meta["position"].as_str() {
            None | Some("above") => Some(Position::Above),
            Some("in") => Some(Position::In),
            Some("below") => Some(Position::Below),
            Some(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
struct List {
    field: usize,
    kind: usize,
    items: usize,
    remeasure: usize,
    offset_of: usize,
}

#[derive(Clone, Copy)]
struct Rail {
    items: usize,
    separator: u32,
}

static LIST: OnceLock<List> = OnceLock::new();
static RAIL: OnceLock<Rail> = OnceLock::new();
static FACE: OnceLock<usize> = OnceLock::new();
static BADGE_TEXT: OnceLock<usize> = OnceLock::new();
static TAGS: Mutex<[(u32, u32, f64, u8); 3]> = Mutex::new([(0, 0, 0.0, 0); 3]);
static FITS_BEFORE_LAYOUT: AtomicBool = AtomicBool::new(false);

static IMAGES: Mutex<Option<HashMap<String, Option<&'static str>>>> = Mutex::new(None);
static HOVERED: AtomicU64 = AtomicU64::new(0);
static HOVER_ARGS: Mutex<Option<HashMap<u64, &'static str>>> = Mutex::new(None);

fn only_loader(image: &Image, anchor: &[u8]) -> Result<usize, String> {
    let mut hits: Vec<usize> = image
        .find(anchor)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [target] => Ok(target),
        _ => Err(format!(
            "{} loader not unique ({} matches)",
            String::from_utf8_lossy(anchor),
            hits.len()
        )),
    }
}

fn entry(image: &Image, anchor: &[u8], count: usize) -> Result<usize, String> {
    let target = only_loader(image, anchor)?;
    if !image.arm64 {
        arguments::forwards(image, target, count).map_err(|refusal| refusal.describe("renderer"))?;
    }
    Ok(target)
}

fn list(image: &Image) -> Result<List, String> {
    let [(rebuild, rebuild_end)] = image.functions_at_column(STATE, 49)[..] else {
        return Err("list rebuild not unique".to_owned());
    };
    let mut check = None;
    let mut loads = Vec::new();
    flow::walk::<()>(image, rebuild, rebuild_end, |insn, state| {
        match (check, insn.op) {
            (None, Op::Branch(taken)) => {
                if let Some(test) = state.test(insn)
                    && test.cond == Cond::Equal
                    && !test.and
                    && test.size == 8
                    && test.rhs == Value::Constant(u64::MAX)
                    && let Value::Loaded { from, offset, size: 8 } = test.lhs
                {
                    check = Some((from, offset as usize, taken));
                }
            }
            (Some((from, _, taken)), Op::Load { pair, mem, size, .. }) if insn.at >= taken && size >= 8 => {
                if let Value::Loaded { from: base, offset, .. } = state.load(mem, 0, size)
                    && base == from
                {
                    loads.push((offset as usize, pair.is_some() || size == 16));
                    if loads.len() == 2 {
                        return ControlFlow::Break(());
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let Some((_, kind, _)) = check else {
        return Err("list items check not found".to_owned());
    };
    let items = match loads[..] {
        [(items, true), ..] => items,
        [(items, false), (len, _)] if len == items + 8 => items,
        _ => return Err("list items not read".to_owned()),
    };

    let mut remeasures: Vec<(usize, usize)> = image
        .functions_at_column(STATE, 28)
        .into_iter()
        .filter(|&(start, end)| {
            let calls: Vec<Option<usize>> = ops::code(image, start, end)
                .into_iter()
                .filter_map(|insn| match insn.op {
                    Op::Call(Target::Direct(target)) => Some(Some(target)),
                    Op::Call(_) => Some(None),
                    _ => None,
                })
                .collect();
            // Remeasure clears the measured heights first, the other rebuild callers do not.
            calls.iter().position(|&target| target == Some(rebuild)) == Some(1)
        })
        .collect();
    // Newer builds have a second such caller, which does not fill the heights with 0xff.
    if remeasures.len() > 1 {
        remeasures.retain(|&(start, end)| {
            ops::code(image, start, end)
                .iter()
                .any(|insn| matches!(insn.op, Op::Immediate { value: 0xff, .. }))
        });
    }
    let [(remeasure, _)] = remeasures[..] else {
        return Err(format!("list remeasure not unique ({} matches)", remeasures.len()));
    };

    let offset_of: Vec<usize> = image
        .functions_at_column(STATE, 24)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let mut fields = Vec::new();
    for site in image.callers(only_loader(image, b"rail-home")?) {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        flow::walk::<()>(image, start, end, |insn, state| {
            let mut target = match insn.op {
                Op::Call(Target::Direct(target)) => Some(target),
                Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
                _ => None,
            };
            for _ in 0..3 {
                let Some(at) = target else {
                    break;
                };
                let thunk = ops::code(image, at, at + 16).into_iter().take(4).find(|insn| {
                    !matches!(
                        insn.op,
                        Op::Move { src: Reg::SP, .. }
                            | Op::Add {
                                src: Reg::SP,
                                imm: 0,
                                ..
                            }
                    ) && !insn
                        .mem
                        .is_some_and(|mem| mem.base == Some(Reg::SP) && mem.mode != Addressing::Offset)
                });
                target = match thunk.map(|insn| insn.op) {
                    Some(Op::Jump(Target::Direct(next))) => Some(next),
                    Some(Op::Jump(Target::Slot(slot))) => image.slot(slot, Slots::InCode),
                    _ => break,
                };
            }
            if let Some(target) = target.filter(|target| offset_of.contains(target))
                && let Value::Offset { offset, .. } = state.argument(0)
                && offset > 0
            {
                fields.push((offset as usize, target));
            }
            ControlFlow::Continue(())
        });
    }
    fields.sort_unstable();
    fields.dedup();
    let [(field, offset_of)] = fields[..] else {
        return Err(format!("rail list field not unique ({} matches)", fields.len()));
    };
    Ok(List {
        field,
        kind,
        items,
        remeasure,
        offset_of,
    })
}

fn rail(image: &Image) -> Result<Rail, String> {
    let renderer = only_loader(image, b"rail-home")?;
    let (start, end) = image.function_bounds(renderer).ok_or("item renderer bounds unknown")?;
    let sites: HashSet<usize> = image
        .find(b"separator")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter(|site| (start..end).contains(site))
        .collect();
    if sites.is_empty() {
        return Err("separator literal not loaded".to_owned());
    }
    // The renderer bounds the index by the items' len and reads the item from the ptr just before it. The kind
    // switch reads an entry from a table and adds it, scaled, to a base.
    let (mut loads, mut read, mut count) = (Vec::new(), None, 0);
    let mut switches = Vec::new();
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        count += 1;
        let size = match (insn.op, insn.flags) {
            (Op::Load { size, .. }, _) => Some(size),
            (Op::Compare { .. }, Flags::Compared(compared)) => Some(compared.size),
            _ => None,
        };
        if count <= 40
            && size == Some(8)
            && let Some(mem) = insn.mem
            && let Value::Loaded {
                from: Holder::Argument(0),
                offset,
                ..
            } = state.load(mem, 0, 8)
        {
            loads.push(offset as usize);
        }
        match insn.op {
            Op::LoadIndexed {
                dst,
                base: Some(table),
                shift,
                size,
                signed,
                ..
            } if shift == size.trailing_zeros() as u8 => {
                if let Value::Address(table) = state.value(table) {
                    read = Some((dst, table, size, signed));
                }
            }
            Op::Index {
                base: Some(base),
                index,
                shift,
                offset: 0,
                ..
            } if let Some((dst, table, size, signed)) = read
                && let Some(other) = [(index, base, true), (base, index, shift == 0)]
                    .into_iter()
                    .find_map(|(read, other, scaled)| (read == dst && scaled).then_some(other))
                && let Value::Address(base) = state.value(other) =>
            {
                switches.push((table, usize::from(size), signed, base, shift));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if switches.is_empty() {
        return Err("kind switch not found".to_owned());
    }
    let next: HashMap<usize, Vec<usize>> = ops::code(image, start, end)
        .into_iter()
        .map(|insn| {
            let to = match insn.op {
                Op::Jump(Target::Direct(target)) => vec![target],
                Op::Branch(target) => vec![target, insn.next()],
                Op::Return | Op::Jump(_) | Op::Trap => Vec::new(),
                _ => vec![insn.next()],
            };
            (insn.at, to)
        })
        .collect();
    let [len, ptr, ..] = loads[..] else {
        return Err("rail items not read".to_owned());
    };
    if len != ptr + 8 {
        return Err("rail items not read".to_owned());
    }
    let mut found: Vec<u32> = Vec::new();
    for (table, size, signed, base, shift) in switches {
        let cases: Vec<usize> = (0..256)
            .map_while(|kind| image.read_uint(table + kind * size, size))
            .map(|entry| match signed {
                true => (entry << (64 - 8 * size)) as isize >> (64 - 8 * size),
                false => entry as isize,
            })
            .map(|entry| base.wrapping_add_signed(entry << shift))
            .take_while(|target| (start..end).contains(target))
            .collect();
        let kinds: Vec<u32> = (0u32..)
            .zip(&cases)
            .filter(|&(_, &case)| {
                let mut seen = HashSet::new();
                let mut queue = vec![case];
                while let Some(at) = queue.pop() {
                    if sites.contains(&at) {
                        return true;
                    }
                    if seen.insert(at)
                        && let Some(to) = next.get(&at)
                    {
                        queue.extend(to.iter().filter(|target| (start..end).contains(*target)));
                    }
                }
                false
            })
            .map(|(kind, _)| kind)
            .collect();
        if kinds.len() == 1 {
            found.extend(kinds);
        }
    }
    found.sort_unstable();
    found.dedup();
    let [separator] = found[..] else {
        return Err(format!("separator kind not unique ({} matches)", found.len()));
    };
    Ok(Rail { items: ptr, separator })
}

fn face(image: &Image) -> Result<usize, String> {
    let [(face, _)] = image.functions_at_column(RAIL_VIEW, 60)[..] else {
        return Err("rail icon face not unique".to_owned());
    };
    // The size is a float, which takes an argument slot on Windows only. Arm64 returns through x8.
    let count = match arguments::abi(image) {
        Ok(arguments::Abi::Win64) => 7,
        Ok(arguments::Abi::Arm64) => 5,
        _ => 6,
    };
    arguments::forwards(image, face, count).map_err(|refusal| refusal.describe("rail icon face"))?;
    Ok(face)
}

fn badge_text(image: &Image) -> Result<usize, String> {
    image
        .choose_in_file(&[BADGE_METRICS], 47, Survivors::One, |(format, end)| {
            flow::walk_with_output(image, format, end, |insn, state| match state.test(insn) {
                Some(test)
                    if test.lhs == Value::Argument(0)
                        && test.rhs == Value::Constant(1000)
                        && test.size == 4
                        && !test.and =>
                {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            })
            .ok_or("badge count format does not compare its count with 1000")?;
            Ok(format)
        })
        .named("badge count format")
}

fn fit(state: usize, index: usize, position: Position, tiles: usize) {
    let Some(list) = LIST.get() else {
        return;
    };
    // SAFETY: `state` is the rail state the hooked renderer was given, `list` was located in the host's code
    // for this layout, and the item is only written while the list's `RefCell` is not borrowed.
    unsafe {
        let rc = ((state + list.field) as *const usize).read_unaligned();
        if ((rc + BORROW) as *const isize).read_unaligned() != 0 {
            return;
        }
        let value = rc + VALUE;
        if ((value + list.kind) as *const u64).read_unaligned() != u64::MAX {
            return;
        }
        let ptr = ((value + list.items) as *const usize).read_unaligned();
        let len = ((value + list.items + 8) as *const usize).read_unaligned();
        if index >= len {
            return;
        }
        let tag = (ptr + index * ITEM + TAG) as *mut u32;
        let current = tag.read_unaligned();
        let slot = position as usize;
        let offset_of: extern "C-unwind" fn(usize, usize) -> f64 = std::mem::transmute(list.offset_of);
        let height = || offset_of(state + list.field, index + 1) - offset_of(state + list.field, index);
        {
            let mut tags = TAGS.lock().unwrap_or_else(|e| e.into_inner());
            let (base, written, applied, retries) = &mut tags[slot];
            if current != *written {
                *base = current;
            }
            // The tag is the item's height in quarter pixels, a tile and its gap are 48.
            let want = base.saturating_add(tiles as u32 * 48 * 4);
            // The list can record the old height after this render, so check it on later ones. Tiles are
            // further apart than 16.
            if current != want {
                tag.write_unaligned(want);
                *written = want;
                *retries = 16;
            } else if *retries == 0 || (height() - *applied).abs() < 16.0 {
                return;
            } else {
                *retries -= 1;
            }
        }
        let remeasure: extern "C-unwind" fn(usize) = std::mem::transmute(list.remeasure);
        remeasure(state + list.field);
        // Reading an offset makes the list apply the rebuilt heights to the positions it draws.
        let now = height();
        TAGS.lock().unwrap_or_else(|e| e.into_inner())[slot].2 = now;
        // A notify during a frame is lost, so ask for the next render once this one is out.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            let _ = crate::plugin_api::notifications::on_app(Gpui::notify_current_view);
        });
    }
}

fn first_of_kind(state: usize, kind: u32) -> Option<usize> {
    let rail = RAIL.get()?;
    // SAFETY: `state` is the rail state Phoenix handed the hooked renderer, and `rail` was located in its bounds check.
    unsafe {
        let ptr = ((state + rail.items) as *const usize).read_unaligned();
        let len = ((state + rail.items + 8) as *const usize).read_unaligned();
        (0..len).find(|&i| ((ptr + i * RAIL_ITEM) as *const u32).read_unaligned() == kind)
    }
}

fn placed(position: Position) -> Vec<crate::plugin_api::extensions::ExtensionEntry> {
    let [entries] =
        crate::plugin_api::extensions::visible_matching([SLOT], |entry| Position::of(entry) == Some(position));
    entries
}

static RAIL_RENDER_TRAMP: AtomicUsize = AtomicUsize::new(0);

fn locate_rail_render(image: &Image) -> Result<usize, String> {
    use crate::patches::locate::functions_referencing;

    let rail_scroll = functions_referencing(image, b"rail-scroll");
    let rail_nav = functions_referencing(image, b"rail-nav");
    let mut guild_hits: Vec<usize> = rail_scroll.intersection(&rail_nav).copied().collect();
    if guild_hits.is_empty() {
        guild_hits = rail_nav
            .iter()
            .flat_map(|&f| image.call_refs(f))
            .filter_map(|site| image.function_start(site))
            .filter(|f| rail_scroll.contains(f))
            .collect();
        guild_hits.sort_unstable();
        guild_hits.dedup();
    }
    let [render] = guild_hits[..] else {
        return Err(format!("GuildRail::render not unique ({} matches)", guild_hits.len()));
    };

    Ok(render)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn fit_rail_after_render(out: *mut u8, rail: usize, window: usize, cx: usize) -> *mut u8 {
    // SAFETY: the locator verified this render entry and its argument count.
    let original: extern "C-unwind" fn(*mut u8, usize, usize, usize) -> *mut u8 =
        unsafe { std::mem::transmute(RAIL_RENDER_TRAMP.load(Ordering::Acquire)) };
    let rendered = original(out, rail, window, cx);
    #[cfg(target_os = "macos")]
    if gpui::is_ready() {
        Gpui::capture_rail_view(window as *mut c_void);
    }
    fit_rail(rail);
    rendered
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_fit_rail_after_render();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_fit_rail_after_render}",
    ".p2align 2",
    "{eq_fit_rail_after_render}:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    str x0, [sp, #16]",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    ldr x0, [sp, #16]",
    "    bl {fit}",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    tramp = sym RAIL_RENDER_TRAMP,
    fit = sym fit_rail,
    eq_fit_rail_after_render = sym eq_fit_rail_after_render,
);

pub(crate) fn install_rail_fit(image: &Image) -> String {
    let result = (|| {
        let target = locate_rail_render(image)?;
        #[cfg(target_arch = "x86_64")]
        let entry = fit_rail_after_render as *const () as usize;
        #[cfg(target_arch = "aarch64")]
        let entry = eq_fit_rail_after_render as *const () as usize;
        crate::utils::arguments::forwards(image, target, if image.arm64 { 3 } else { 4 })
            .map_err(|error| error.describe("server list rail render"))?;
        // SAFETY: the native render ABI is validated, and the entry sets its trampoline before patching.
        unsafe { crate::utils::hook::Hook::install(target, entry, &RAIL_RENDER_TRAMP) }?;
        Ok::<_, String>(target - image.base)
    })();
    match result {
        Ok(address) => rail_render_hooked(Some(address)),
        Err(err) => format!("{} ({err})", rail_render_hooked(None)),
    }
}

extern "C" fn fit_rail(rail: usize) {
    if gpui::is_ready() {
        fit_tiles(rail);
    }
}

fn fit_tiles(rail: usize) {
    for position in Position::ALL {
        let index = match position {
            Position::Above => Some(0),
            Position::In => RAIL.get().and_then(|found| first_of_kind(rail, found.separator)),
            Position::Below => first_of_kind(rail, ADD_SERVER_KIND),
        };
        if let Some(index) = index {
            fit(rail, index, position, placed(position).len());
        }
    }
}

fn rail_render_hooked(at: Option<usize>) -> String {
    let Some(at) = at else {
        return "server_list: GuildRail::render is not hooked, so the rail is fitted from its rows and an added \
                tile can sit under the next icon until the rail redraws"
            .to_owned();
    };
    FITS_BEFORE_LAYOUT.store(true, Ordering::Release);
    format!("server_list: fits the rail before layout from GuildRail::render at {at:#x}")
}

fn on_server_list_click(arg: &'static str) {
    dispatch("equicord:extension-click", arg);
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
    crate::bridge::dispatch_event(event, payload);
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

fn on_server_list_right_click(arg: &'static str, _app: *mut c_void) {
    dispatch("equicord:extension-context", arg);
}

static PRESSED: Mutex<Option<&'static str>> = Mutex::new(None);

fn on_server_list_release(app: *mut c_void) {
    if PRESSED.lock().unwrap_or_else(|err| err.into_inner()).take().is_some() {
        Gpui::notify_current_view(app);
    }
}

fn on_server_list_mouse_down(arg: &'static str, app: *mut c_void) {
    *PRESSED.lock().unwrap_or_else(|err| err.into_inner()) = Some(arg);
    Gpui::notify_current_view(app);
    dispatch("equicord:extension-mousedown", arg);
}

fn on_server_list_hover(key: u64, hovered: bool, _app: *mut c_void) {
    let arg = HOVER_ARGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|args| args.get(&key).copied());
    let Some(arg) = arg else {
        return;
    };
    let event = if hovered {
        "equicord:extension-mouseenter"
    } else {
        "equicord:extension-mouseleave"
    };
    dispatch(event, arg);
}

fn wrap(out: *mut [u64; 4], position: Position, app: usize) -> usize {
    if out.is_null() || !gpui::is_ready() {
        return 0;
    }
    // SAFETY: `out` holds the initialized 32-byte `AnyElement` written by the hooked renderer.
    let orig = unsafe { *out };
    if orig[0] == 0 {
        return 0;
    }
    let mut entries = placed(position);
    if entries.is_empty() {
        return 0;
    }
    let priority =
        |entry: &crate::plugin_api::extensions::ExtensionEntry| entry.meta["priority"].as_f64().unwrap_or(0.0);
    entries.sort_by(|a, b| priority(b).total_cmp(&priority(a)));

    let g = Gpui;
    let mut col = g.gap(g.flex_col(g.flex(g.div())), 8.0);
    if position != Position::Below {
        col = g.push_any(col, orig);
    }

    for entry in &entries {
        let (owner, id) = (entry.owner.as_str(), entry.id.as_str());
        let Ok(arg) = gpui::interned(&format!("server_list\x1f{owner}\x1f{id}")) else {
            continue;
        };
        let tooltip = match entry.meta["tooltip"].as_str().map(str::trim) {
            Some(tooltip) if !tooltip.is_empty() => tooltip.to_owned(),
            _ => short_label(entry, 100),
        };
        let selected = entry.meta["selected"].as_bool().unwrap_or(false);
        let unread = entry.meta["unread"].as_bool().unwrap_or(false);
        let (color, hover, bg) = Gpui::slot_icon_colors(&entry.meta);
        let bg = bg.or(Some([0.65, 0.08, 0.22, 0.72]));
        let icon = g.valid_icon(&entry.meta);
        let icon_size = entry.meta["iconSize"].as_f64().unwrap_or(20.0).clamp(1.0, 40.0) as f32;
        let image = entry.meta["imageUrl"]
            .as_str()
            .filter(|url| url.starts_with("https://"))
            .and_then(|url| {
                let mut images = IMAGES.lock().unwrap_or_else(|e| e.into_inner());
                let images = images.get_or_insert_with(HashMap::new);
                if let Some(&asset) = images.get(url) {
                    return asset;
                }
                images.insert(url.to_owned(), None);
                let url = url.to_owned();
                std::thread::spawn(move || {
                    let mut hasher = DefaultHasher::new();
                    url.hash(&mut hasher);
                    let Ok(asset) = gpui::interned_asset(&format!("equicord/server_list/{:x}", hasher.finish())) else {
                        return;
                    };
                    let Some(bytes) = crate::plugin_api::badges::recognition::download(&url) else {
                        crate::log(&format!("server_list: could not download {url}"));
                        return;
                    };
                    crate::components::artwork::add(asset, bytes);
                    IMAGES
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_or_insert_with(HashMap::new)
                        .insert(url, Some(asset));
                });
                None
            });

        let tile = if entry.meta.get("node").is_some_and(serde_json::Value::is_object) {
            let node = crate::components::settings::tabs::plugins::render_extension_node(
                &g,
                "server_list",
                owner,
                id,
                &entry.meta["node"],
            );
            g.slot_glyph_button(arg, &tooltip, node, 40.0, 12.0, bg, on_server_list_click)
        } else if let Some(image) = image {
            let image = g.animated_cover_image(image, 40.0, 12.0, 0);
            g.slot_glyph_button(arg, &tooltip, image, 40.0, 12.0, bg, on_server_list_click)
        } else if let (Some(icon), false) = (icon, entry.meta["showLabel"].as_bool().unwrap_or(false))
            && let (Some(&face), Some(glyph), true) = (FACE.get(), Gpui::icon_id(icon), app != 0)
        {
            let face = |id: &'static str, active: bool| {
                // SAFETY: `face` is the rail's icon face with its argument count checked, `app` is the App of the
                // rail render this runs in and `id` is static. It returns an AnyElement through the C sret.
                let element = unsafe {
                    let build: extern "C" fn(*const u8, usize, u16, f32, bool, usize) -> [u64; 4] =
                        std::mem::transmute(face);
                    build(id.as_ptr(), id.len(), glyph, icon_size, active, app)
                };
                g.push_any(g.div(), element)
            };
            let mut area = g.group(face(arg, selected), FACE_GROUP);
            if !selected && let Ok(hover) = gpui::interned(&format!("{arg}\x1fhover")) {
                let hover = g.style(face(hover, true), |style| {
                    style.put(style.layout.position, 1u8); // Absolute
                    style.px::<4>(style.layout.inset, 0.0);
                    style.put(style.layout.opacity, 1u32);
                    style.put(style.layout.opacity + 4, 0.0f32);
                });
                area = g.child(
                    area,
                    g.group_hover(hover, FACE_GROUP, |style| {
                        style.put(style.layout.opacity, 1u32);
                        style.put(style.layout.opacity + 4, 1.0f32);
                    }),
                );
            }
            g.child(area, g.cover_button(arg, &tooltip, 2, on_server_list_click))
        } else if let (Some(icon), false) = (icon, entry.meta["showLabel"].as_bool().unwrap_or(false)) {
            g.slot_icon_button(
                arg,
                &tooltip,
                icon,
                40.0,
                icon_size,
                12.0,
                color,
                hover,
                bg,
                on_server_list_click,
            )
        } else {
            let label = &short_label(entry, 12);
            let variant = Gpui::slot_button_variant(&entry.meta);
            g.button_for_icon(g.div(), arg, label, variant, 0, icon, on_server_list_click)
        };
        let mut tile = g.child(g.flex(g.div()), tile);
        if entry.meta["contextMenu"].as_bool().unwrap_or(false) {
            tile = g.attach_right_click(tile, arg, on_server_list_right_click);
        }
        tile = crate::plugin_api::button_menu::attach(
            &g,
            tile,
            entry,
            crate::plugin_api::button_menu::Placement::Right(40.0),
        );

        let badge = match &entry.meta["badge"] {
            serde_json::Value::Number(count) => count.as_u64().filter(|&count| count > 0).map(|count| {
                let count = u32::try_from(count).unwrap_or(u32::MAX);
                let text = match BADGE_TEXT.get() {
                    Some(&format) => {
                        let mut text = SharedString::new("");
                        // SAFETY: `format` is Phoenix's badge count format `fn(out, count, plus)`, which writes
                        // a SharedString to `text`.
                        unsafe {
                            #[cfg(not(target_arch = "aarch64"))]
                            {
                                let format: extern "C" fn(*mut SharedString, u32, bool) = std::mem::transmute(format);
                                format(&mut text, count, false);
                            }
                            #[cfg(target_arch = "aarch64")]
                            arm64::call_sret(
                                format,
                                (&mut text as *mut SharedString).cast(),
                                [count as usize, 0, 0, 0, 0, 0, 0, 0],
                            );
                        }
                        text
                    }
                    None if count < 1000 => SharedString::owned(&count.to_string()),
                    None => SharedString::owned(&format!("{}k+", (count / 1000).min(9))),
                };
                let width = match count {
                    ..10 => 16.0,
                    10..100 => 22.0,
                    _ => 30.0,
                };
                (text, Some(width))
            }),
            serde_json::Value::String(text) if !text.is_empty() => Some((SharedString::owned(text), None)),
            _ => None,
        };
        if let Some((badge, width)) = badge {
            let text = parse_color(entry.meta["badgeTextColor"].as_str(), [0.0, 0.0, 1.0, 1.0]);
            let badge = g.flex(g.text_shared(badge, 11.0, 700.0, text));
            let color = parse_color(entry.meta["badgeColor"].as_str(), RED);
            let badge = g.style(badge, |style| {
                style.put(style.layout.position, 1u8); // Absolute
                style.px::<1>(style.layout.inset + 8, -4.0);
                style.px::<1>(style.layout.inset + 16, -4.0);
                match width {
                    Some(width) => {
                        style.px::<1>(style.layout.size, width);
                        style.px::<1>(style.layout.size + 8, 16.0);
                        style.put(style.layout.align_items, 4u8); // Center
                        style.put(style.layout.justify_content, 4u8); // Center
                    }
                    None => {
                        style.px::<1>(style.layout.padding + 8, 4.0);
                        style.px::<1>(style.layout.padding + 24, 4.0);
                    }
                }
                style.px::<4>(style.layout.corner_radii, 8.0);
                style.background(color);
            });
            tile = g.child(tile, badge);
        }
        if entry.meta["hover"].as_bool().unwrap_or(false) {
            let mut hasher = DefaultHasher::new();
            arg.hash(&mut hasher);
            let key = hasher.finish() | 1;
            HOVER_ARGS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, arg);
            tile = g.attach_hover_id(tile, key, &HOVERED, on_server_list_hover);
        }
        let nudge = entry.meta["nudgeOnClick"].as_bool().unwrap_or(true);
        if nudge || entry.meta["mouseDown"].as_bool().unwrap_or(false) {
            let mut wrapper = g.flex(g.div());
            if nudge && *PRESSED.lock().unwrap_or_else(|err| err.into_inner()) == Some(arg) {
                wrapper = g.style(wrapper, |style| style.px::<1>(style.layout.inset, 1.0));
            }
            tile = g.attach_press(
                g.child(wrapper, tile),
                arg,
                on_server_list_mouse_down,
                on_server_list_release,
            );
        }

        let mut row = g.style(g.flex(g.div()), |style| {
            style.width(1.0);
            style.put(style.layout.justify_content, 4u8); // Center
        });
        if entry.meta["showPill"].as_bool().unwrap_or(true) {
            let height = if selected {
                40.0
            } else if unread {
                8.0
            } else {
                0.0
            };
            let mut pill = g.style(g.div(), |style| {
                style.put(style.layout.position, 1u8); // Absolute
                style.px::<1>(style.layout.inset, (40.0 - height) * 0.5);
                style.px::<1>(style.layout.inset + 24, 0.0);
                style.px::<1>(style.layout.size, 4.0);
                style.px::<1>(style.layout.size + 8, height);
                style.px::<4>(style.layout.corner_radii, 2.0);
                style.background([0.0, 0.0, 1.0, 1.0]);
            });
            if !selected {
                pill = g.group_hover(pill, "equicord-server-list", |style| {
                    style.px::<1>(style.layout.inset, 10.0);
                    style.px::<1>(style.layout.size + 8, 20.0);
                });
                row = g.group(row, "equicord-server-list");
            }
            row = g.child(row, pill);
        }
        col = g.child(col, g.child(row, tile));
    }
    if position == Position::Below {
        col = g.push_any(col, orig);
    }

    // SAFETY: `orig` was moved into `col`; `into_any` replaces `*out` with the wrapped `AnyElement`.
    g.into_any(col, out.cast());
    entries.len()
}

fn place(out: *mut [u64; 4], state: usize, index: usize, position: Position, app: usize) {
    let tiles = wrap(out, position, app);
    if !FITS_BEFORE_LAYOUT.load(Ordering::Acquire) {
        fit(state, index, position, tiles);
    }
}

extern "C" fn eq_rail_item_post(out: *mut [u64; 4], index: usize, state: usize, app: usize, window: usize) {
    if gpui::is_ready() {
        Gpui::capture_rail_view(window as *mut c_void);
    }
    // Index 0 of the rail is Home.
    if index == 0 {
        place(out, state, index, Position::Above, app);
        return;
    }
    let Some(rail) = RAIL.get() else {
        return;
    };
    if first_of_kind(state, rail.separator) == Some(index) {
        place(out, state, index, Position::In, app);
    }
}

extern "C" fn eq_rail_add_post(out: *mut [u64; 4], kind: u32, state: usize, index: usize, app: usize) {
    if kind == ADD_SERVER_KIND {
        place(out, state, index, Position::Below, app);
    }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_rail_item_entry();
    fn eq_rail_add_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_rail_item_entry}",
    ".p2align 2",
    "{eq_rail_item_entry}:",
    "    stp x29, x30, [sp, #-64]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    stp x21, x22, [sp, #32]",
    "    str x23, [sp, #48]",
    "    mov x19, x8",
    "    mov x20, x1",
    "    mov x21, x0",
    "    mov x22, x5",
    "    mov x23, x6",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov x1, x20",
    "    mov x2, x21",
    "    ldr x3, [x23]",
    "    mov x4, x22",
    "    bl {post}",
    "    ldr x23, [sp, #48]",
    "    ldp x21, x22, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #64",
    "    ret",
    tramp = sym ITEM_TRAMP,
    post = sym eq_rail_item_post,
    eq_rail_item_entry = sym eq_rail_item_entry,
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {eq_rail_add_entry}",
    ".p2align 2",
    "{eq_rail_add_entry}:",
    "    stp x29, x30, [sp, #-64]!",
    "    mov x29, sp",
    "    stp x19, x20, [sp, #16]",
    "    stp x21, x22, [sp, #32]",
    "    str x23, [sp, #48]",
    "    mov x19, x8",
    "    mov x21, x0",
    "    mov x22, x1",
    "    mov x23, x4",
    "    mov w20, #0",
    "    cbz x2, 1f",
    "    cmp x2, #0x10000",
    "    b.lo 1f",
    "    ldr w20, [x2]",
    "1:",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    blr x16",
    "    mov x0, x19",
    "    mov w1, w20",
    "    mov x2, x21",
    "    mov x3, x22",
    "    ldr x4, [x23]",
    "    bl {post}",
    "    ldr x23, [sp, #48]",
    "    ldp x21, x22, [sp, #32]",
    "    ldp x19, x20, [sp, #16]",
    "    ldp x29, x30, [sp], #64",
    "    ret",
    tramp = sym ADD_TRAMP,
    post = sym eq_rail_add_post,
    eq_rail_add_entry = sym eq_rail_add_entry,
);

#[cfg(target_arch = "x86_64")]
type Item = extern "C-unwind" fn(*mut [u64; 4], usize, usize, usize, usize, usize, usize, usize) -> *mut [u64; 4];

#[cfg(target_arch = "x86_64")]
#[allow(clippy::too_many_arguments)]
extern "C-unwind" fn item_detour(
    out: *mut [u64; 4],
    state: usize,
    index: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
) -> *mut [u64; 4] {
    // SAFETY: set before the entry is patched.
    let original: Item = unsafe { std::mem::transmute(ITEM_TRAMP.load(Ordering::Acquire)) };
    original(out, state, index, a, b, c, d, e);
    // SAFETY: the last argument is the renderer's `&mut Context`, which starts with the App.
    let app = unsafe { (e as *const usize).read() };
    eq_rail_item_post(out, index, state, app, d);
    out
}

#[cfg(target_arch = "x86_64")]
type Add = extern "C-unwind" fn(*mut [u64; 4], usize, usize, *const u32, usize, usize) -> *mut [u64; 4];

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn add_detour(
    out: *mut [u64; 4],
    state: usize,
    index: usize,
    item: *const u32,
    c: usize,
    d: usize,
) -> *mut [u64; 4] {
    let kind = if item.is_null() || (item as usize) < 0x10000 {
        0
    } else {
        // SAFETY: `item` is the rail item the renderer switches on, read before the renderer takes it.
        unsafe { item.read_unaligned() }
    };
    // SAFETY: set before the entry is patched.
    let original: Add = unsafe { std::mem::transmute(ADD_TRAMP.load(Ordering::Acquire)) };
    original(out, state, index, item, c, d);
    // SAFETY: the last argument is the renderer's `&mut Context`, which starts with the App.
    let app = unsafe { (d as *const usize).read() };
    eq_rail_add_post(out, kind, state, index, app);
    out
}

pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    #[cfg(target_arch = "aarch64")]
    let detours = [
        eq_rail_item_entry as *const () as usize,
        eq_rail_add_entry as *const () as usize,
    ];
    #[cfg(target_arch = "x86_64")]
    let detours = [item_detour as *const () as usize, add_detour as *const () as usize];
    let mut status = Vec::new();
    match list(image) {
        Ok(found) => {
            status.push(format!(
                "fits the rail list through {:#x}",
                found.remeasure - image.base
            ));
            let _ = LIST.set(found);
        }
        Err(err) => status.push(format!("rail list fit: {err}")),
    }
    match rail(image) {
        Ok(found) => {
            let _ = RAIL.set(found);
        }
        Err(err) => status.push(format!("rail separator: {err}")),
    }
    match face(image) {
        Ok(found) => {
            status.push(format!(
                "draws icon tiles with the rail face at {:#x}",
                found - image.base
            ));
            let _ = FACE.set(found);
        }
        Err(err) => status.push(format!("icon face: {err}")),
    }
    match badge_text(image) {
        Ok(found) => {
            let _ = BADGE_TEXT.set(found);
        }
        Err(err) => status.push(format!("badge count: {err}")),
    }
    for (name, anchor, count, detour, trampoline) in [
        (
            "rail item renderer",
            b"rail-home".as_slice(),
            ITEM_ARGUMENTS,
            detours[0],
            &ITEM_TRAMP,
        ),
        (
            "add button",
            b"rail-add-menu".as_slice(),
            ADD_ARGUMENTS,
            detours[1],
            &ADD_TRAMP,
        ),
    ] {
        let target = match entry(image, anchor, count) {
            Ok(target) => target,
            Err(err) => {
                status.push(format!("{name}: {err}"));
                continue;
            }
        };
        // SAFETY: both are guild rail renderers that write an `AnyElement` to their sret. On x86 `forwards`
        // checked that they take no argument the detour drops.
        match unsafe { Hook::install(target, detour, trampoline) } {
            Ok(hook) => {
                std::mem::forget(hook);
                status.push(format!("hooked the {name} at {:#x}", target - image.base));
            }
            Err(err) => status.push(format!("{name}: hook install failed at {target:#x}: {err}")),
        }
    }
    format!("server_list: {}", status.join(", "))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Index, Offset, Pins};

    const HOME_KIND: u32 = 1;
    const HOME_TAG: u32 = 160;
    const SEPARATOR_TAG: u32 = 40;
    const ADD_SERVER_TAG: u32 = 200;
    const ONE_TILE_IN_QUARTER_PIXELS: u32 = 192;

    static REMEASURED: AtomicUsize = AtomicUsize::new(0);

    extern "C-unwind" fn remeasure(_: usize) {
        REMEASURED.fetch_add(1, Ordering::Relaxed);
    }

    extern "C-unwind" fn offset_of(_: usize, _: usize) -> f64 {
        0.0
    }

    #[test]
    fn fitting_the_rail_raises_home_by_one_above_tile_and_leaves_the_others() {
        let _home = crate::api::settings_model::tests::Home::new("server-list-fit");
        let list = *super::LIST.get_or_init(|| super::List {
            field: 0x348,
            kind: 0x220,
            items: 0x230,
            remeasure: remeasure as *const () as usize,
            offset_of: offset_of as *const () as usize,
        });
        let rail = *super::RAIL.get_or_init(|| super::Rail {
            items: 0x358,
            separator: 8,
        });

        let kinds = [HOME_KIND, rail.separator, super::ADD_SERVER_KIND];
        let rail_items: Vec<[u32; 4]> = kinds.iter().map(|&kind| [kind, 0, 0, 0]).collect();
        let mut list_items: Vec<[u32; 4]> = [HOME_TAG, SEPARATOR_TAG, ADD_SERVER_TAG]
            .iter()
            .map(|&tag| [0, 0, tag, 0])
            .collect();
        let mut cell = vec![0u64; (super::VALUE + list.items + 16).div_ceil(8)];
        let mut state = vec![0u64; (list.field.max(rail.items) + 16).div_ceil(8)];
        let write = |memory: &mut Vec<u64>, offset: usize, value: u64| memory[offset / 8] = value;
        write(&mut cell, super::VALUE + list.kind, u64::MAX);
        write(&mut cell, super::VALUE + list.items, list_items.as_mut_ptr() as u64);
        write(&mut cell, super::VALUE + list.items + 8, list_items.len() as u64);
        write(&mut state, list.field, cell.as_ptr() as u64);
        write(&mut state, rail.items, rail_items.as_ptr() as u64);
        write(&mut state, rail.items + 8, rail_items.len() as u64);

        crate::plugin_api::extensions::register("ServerListFitPlugin", "server_list", "", "quest", json!({}))
            .expect("registers the tile");
        super::fit_tiles(state.as_ptr() as usize);
        crate::plugin_api::extensions::clear_owner("ServerListFitPlugin");

        let tags: Vec<u32> = list_items.iter().map(|item| item[2]).collect();
        assert_eq!(
            tags,
            [HOME_TAG + ONE_TILE_IN_QUARTER_PIXELS, SEPARATOR_TAG, ADD_SERVER_TAG]
        );
        assert_eq!(REMEASURED.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn locates_server_list_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            if variable == "KITTYCORD_TEST_MACHO" && !image.arm64 {
                let rail = super::locate_rail_render(&image).unwrap();
                crate::utils::arguments::forwards(&image, rail, 4).unwrap();
            }
            let mut pins = Pins::open(&image, "server_list");
            let found = |anchor, count| {
                super::entry(&image, anchor, count)
                    .ok()
                    .map(|at| Address(at - image.base))
            };
            let item = found(b"rail-home", super::ITEM_ARGUMENTS);
            if image.arm64 && variable != "KITTYCORD_TEST_MACHO" {
                assert!(item.is_some(), "{variable}: missing main window capture");
            }
            pins.pin("item_renderer", item);
            pins.pin("renderer", found(b"rail-add-menu", super::ADD_ARGUMENTS));
            let list = super::list(&image).ok();
            pins.pin("list_offset", list.map(|list| Offset(list.field)));
            pins.pin("items_kind_offset", list.map(|list| Offset(list.kind)));
            pins.pin("items_offset", list.map(|list| Offset(list.items)));
            pins.pin("remeasure", list.map(|list| Address(list.remeasure - image.base)));
            pins.pin("offset_of", list.map(|list| Address(list.offset_of - image.base)));
            let rail = super::rail(&image).ok();
            pins.pin("rail_items_offset", rail.map(|rail| Offset(rail.items)));
            pins.pin("separator_kind", rail.map(|rail| Index(rail.separator as usize)));
            pins.pin("icon_face", super::face(&image).ok().map(|at| Address(at - image.base)));
            pins.pin(
                "badge_count_format",
                super::badge_text(&image).ok().map(|at| Address(at - image.base)),
            );
        }
    }
}
