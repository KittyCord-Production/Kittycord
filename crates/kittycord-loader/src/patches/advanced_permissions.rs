use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use iced_x86::Register;

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, box_pool_click_field, box_pool_make_mut, functions_referencing};
use crate::api::{SharedString, settings_model};
use crate::components::gpui::locate::{Base, field_load};
use crate::components::gpui::{self, Gpui};
use crate::utils::arguments::forwards;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Insn, Op};

const EXPANDED_WINDOW: usize = 0x20;
const LONGEST_INSTRUCTION: usize = 15;
const BOX_WINDOW: usize = 0x40;
const CLICK_WINDOW: usize = 0x60;
const CLICK_LOAD_WITHIN: usize = 5;
const MOST_ALIGN: usize = 16;
const MOST_STATE: usize = 0x10000;
const TEXT_STYLE_TITLE: u16 = 0x17;
const ICON_SIZE_PX: f32 = 20.0;
const ICON_KIND: u32 = 6;
const ICON_CHEVRON_DOWN: u16 = 0x75;
const ICON_CHEVRON_RIGHT: u16 = 0x77;
const ICON_FLAGS: u16 = 0x100;
const THEME_ICON_COLOR: usize = 0x624;

static STATE_MUT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static PAGE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static HEADER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static LAYOUT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ADAPTER_TRAMP: AtomicUsize = AtomicUsize::new(0);

static TARGETS: OnceLock<Targets> = OnceLock::new();
static LAST_STATE: AtomicUsize = AtomicUsize::new(0);
static LAST_ENTITY: AtomicU64 = AtomicU64::new(0);
static SIMPLIFIED_OPEN: AtomicBool = AtomicBool::new(true);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub state_mut: usize,
    pub expanded: usize,
    pub state_size: usize,
    pub advanced_page: usize,
    pub advanced_header: usize,
    pub simple_view_layout: usize,
    pub perms_adapter: usize,
    pub click: Option<(usize, usize)>,
    pub drop_slow: usize,
    pub empty_div: usize,
    pub flex: usize,
    pub flex_col: usize,
    pub items_center: usize,
    pub gap: usize,
    pub text: usize,
    pub icon: usize,
    pub set_id: usize,
    pub append_child: usize,
}

#[repr(C)]
struct SimpleViewProps {
    private_card: usize,
    sync_card: usize,
    stage_card: usize,
    title_kind: u16,
    expanded: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SimplifiedCard {
    Hide,
    Collapse,
    Show,
}

#[repr(C)]
struct IconProps {
    kind: u32,
    size: f32,
    color: u32,
    zero: [u32; 3],
    icon_id: u16,
    flags: u16,
}

#[repr(C)]
struct TypeId(u64, u64);

#[repr(C)]
struct AnyVtable {
    drop: extern "C" fn(*mut u8),
    size: usize,
    align: usize,
    type_id: extern "C" fn(*const u8) -> TypeId,
}

extern "C" fn drop_message(_: *mut u8) {}

extern "C" fn message_type(_: *const u8) -> TypeId {
    TypeId(0x4571_7569_636f_7264, 0x4164_7650_6572_6d73)
}

static MESSAGE: AnyVtable = AnyVtable {
    drop: drop_message,
    size: 8,
    align: 8,
    type_id: message_type,
};

fn unique(found: BTreeSet<usize>, what: &str) -> Result<usize, String> {
    match found.iter().copied().collect::<Vec<_>>()[..] {
        [one] => Ok(one),
        _ => Err(format!(
            "AdvancedPermissions: {what} not unique ({} matches)",
            found.len()
        )),
    }
}

fn locate_expanded(
    image: &Image,
    simple_view: usize,
    state_mut: usize,
    layout: usize,
    state_size: usize,
) -> Result<usize, String> {
    let (start, end) = image.function_bounds(simple_view).ok_or("simple view has no bounds")?;
    let sites = image.branches(start, end, Callees::DIRECT_AND_SLOT_CALLS);
    let layout_at = sites
        .iter()
        .position(|&(_, target)| target == layout)
        .ok_or("layout call missing")?;
    let (site, _) = sites[..layout_at]
        .iter()
        .rev()
        .find(|&&(_, target)| target == state_mut)
        .copied()
        .ok_or("state getter call missing")?;
    let after = ops::code(image, site, end.min(site + LONGEST_INSTRUCTION))
        .first()
        .map(Insn::next)
        .ok_or("state getter call undecodable")?;
    let returned = Base {
        x86: Register::RAX,
        arm64: 0,
    };
    field_load(image, after, EXPANDED_WINDOW, returned, size_of::<u8>(), 0..state_size)
        .map_err(|refusal| refusal.describe("the simple view"))
}

fn locate_state_size(image: &Image, start: usize, end: usize) -> Result<usize, String> {
    let sizes: BTreeSet<usize> = image
        .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .filter_map(|(_, target)| box_size(image, target))
        .collect();
    match sizes.iter().copied().collect::<Vec<_>>()[..] {
        [size] => Ok(size),
        _ => Err(format!("state allocation size not unique ({} sizes)", sizes.len())),
    }
}

fn valid_box(size: Option<u64>, align: Option<u64>) -> Option<usize> {
    let (size, align) = (usize::try_from(size?).ok()?, usize::try_from(align?).ok()?);
    (align.is_power_of_two() && align <= MOST_ALIGN && size > 0 && size <= MOST_STATE && size % align == 0)
        .then_some(size)
}

fn box_size(image: &Image, function: usize) -> Option<usize> {
    let constant = |value| match value {
        Value::Constant(constant) => Some(constant),
        _ => None,
    };
    flow::walk(image, function, function + BOX_WINDOW, |insn, state| match insn.op {
        Op::Call(_) => match valid_box(constant(state.argument(0)), constant(state.argument(1))) {
            found @ Some(_) => ControlFlow::Break(found),
            None => ControlFlow::Continue(()),
        },
        Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap => ControlFlow::Break(None),
        _ => ControlFlow::Continue(()),
    })
    .flatten()
}

fn locate_click(image: &Image, make_mut: usize, callers: &[usize]) -> Result<(usize, usize), String> {
    let mut sites: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for &site in callers {
        if let Some(bounds) = image.function_bounds(site) {
            sites.entry(bounds).or_default().push(site);
        }
    }
    let mut fields: HashMap<usize, usize> = HashMap::new();
    for ((start, end), sites) in sites {
        let mut found = vec![(None, Vec::new(), 0); sites.len()];
        let last = sites.iter().max().map_or(end, |&site| end.min(site + CLICK_WINDOW));
        flow::walk::<()>(image, start, last, |insn, state| {
            for (&site, (field, stored, seen)) in sites.iter().zip(found.iter_mut()) {
                if !(site..site + CLICK_WINDOW).contains(&insn.at) {
                    continue;
                }
                *seen += 1;
                match insn.op {
                    Op::Load { mem, size: 8, .. } if field.is_none() && *seen <= CLICK_LOAD_WITHIN => {
                        if let Value::Loaded {
                            from: Holder::Returned(_),
                            offset: offset @ 1..,
                            ..
                        } = state.load(mem, 0, 8)
                        {
                            *field = Some(offset);
                        }
                    }
                    Op::Store {
                        src,
                        pair: None,
                        mem,
                        size: 8,
                    } if matches!(state.operand(src), Value::Address(_)) => stored.push(mem.accessed()),
                    _ => {}
                }
            }
            ControlFlow::Continue(())
        });
        for (field, stored, _) in found {
            if let Some(field) = field.filter(|&field| stored.contains(&(field + 8))) {
                *fields.entry(field as usize).or_default() += 1;
            }
        }
    }
    let mut counted: Vec<(usize, usize)> = fields.into_iter().map(|(field, count)| (count, field)).collect();
    counted.sort_unstable();
    match counted[..] {
        [.., (second, _), (first, field)] if first > 2 * second => Ok((make_mut, field)),
        [(first, field)] if first > 2 => Ok((make_mut, field)),
        _ => Err(format!("AdvancedPermissions: click field unclear {counted:x?}")),
    }
}

fn locate_adapter(image: &Image, message: &[u8]) -> Result<usize, String> {
    let downcast = unique(functions_referencing(image, message), "PermsMsg downcast")?;
    let callers: BTreeSet<usize> = image
        .callers(downcast)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    unique(
        callers
            .iter()
            .copied()
            .filter(|&caller| {
                let mut reached = vec![caller];
                for _ in 0..3 {
                    reached = reached
                        .into_iter()
                        .flat_map(|at| image.callees(at, OUTSIDE_DIRECT_AND_SLOT_CALLS))
                        .collect();
                }
                callers.iter().any(|other| *other != caller && reached.contains(other))
            })
            .collect(),
        "PermsMsg adapter",
    )
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    let advanced_header = unique(functions_referencing(image, b"ch-advanced-block"), "advanced header")?;
    let simple_view_layout = unique(
        image
            .callers(advanced_header)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect(),
        "simple view layout",
    )?;
    let simple_view = unique(functions_referencing(image, b"csp-simple-view"), "simple view")?;
    let advanced_page = unique(functions_referencing(image, b"csp-advanced"), "advanced page")?;
    let sv_calls = image.callees(simple_view, OUTSIDE_DIRECT_AND_SLOT_CALLS);
    let adv_calls: BTreeSet<usize> = image
        .callees(advanced_page, OUTSIDE_DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .collect();
    let layout_idx = sv_calls
        .iter()
        .position(|&at| at == simple_view_layout)
        .ok_or("AdvancedPermissions: simple view layout call missing")?;
    let state_mut = sv_calls
        .get(layout_idx.wrapping_sub(1))
        .copied()
        .filter(|at| adv_calls.contains(at))
        .ok_or("AdvancedPermissions: state getter not before simple view layout")?;
    let (state_start, state_end) = image
        .function_bounds(state_mut)
        .ok_or("AdvancedPermissions: state getter has no bounds")?;
    let state_size =
        locate_state_size(image, state_start, state_end).map_err(|err| format!("AdvancedPermissions: {err}"))?;
    let expanded = locate_expanded(image, simple_view, state_mut, simple_view_layout, state_size)
        .map_err(|err| format!("AdvancedPermissions: expanded flag {err}"))?;

    let perms_adapter = locate_adapter(
        image,
        b"discord_desktop_channel_list_view::channel_permissions::PermsMsg",
    )?;
    let (make_mut, callers) = box_pool_make_mut(image).ok_or("AdvancedPermissions: no box_pool.rs make_mut")?;
    let click = box_pool_click_field(image, &callers)
        .ok()
        .map(|field| (make_mut, field))
        .or_else(|| locate_click(image, make_mut, &callers).ok());
    let drop_slow = unique(
        image
            .callees(make_mut, OUTSIDE_DIRECT_AND_SLOT_CALLS)
            .into_iter()
            .filter(|&at| {
                // The panic helper make_mut also calls is as small but never returns.
                let returns = image
                    .function_bounds(at)
                    .is_some_and(|(s, e)| ops::code(image, s, e).iter().any(|insn| insn.op == Op::Return));
                image
                    .function_bounds(at)
                    .is_some_and(|(s, e)| (0x30..0x80).contains(&(e - s)))
                    && !image.callees(at, OUTSIDE_DIRECT_AND_SLOT_CALLS).is_empty()
                    && returns
            })
            .collect(),
        "Rc drop_slow",
    )?;

    let svl_calls = image.callees(simple_view_layout, OUTSIDE_DIRECT_AND_SLOT_CALLS);
    let ah_calls = image.callees(advanced_header, OUTSIDE_DIRECT_AND_SLOT_CALLS);
    // Newer builds build the icon props in two calls before the icon push.
    let split = if ah_calls.get(12) == svl_calls.first() { 0 } else { 2 };
    if svl_calls.len() < 11 || ah_calls.len() < 14 + split {
        return Err("AdvancedPermissions: unexpected call list length".to_owned());
    }
    let empty_div = svl_calls[0];
    let flex = svl_calls[1];
    let flex_col = svl_calls[2];
    let gap = ah_calls[5];
    let append_child = ah_calls[7];
    let items_center = ah_calls[3];
    let text = ah_calls[6];
    let icon = ah_calls[10 + split];
    let set_id = ah_calls[13 + split];
    // The layout gains calls between its helpers across builds, so only their order is checked there.
    let in_layout = [gap, append_child, advanced_header]
        .into_iter()
        .try_fold(3, |from, helper| {
            svl_calls[from..]
                .iter()
                .position(|&at| at == helper)
                .map(|at| from + at + 1)
        });
    if ah_calls[1] != empty_div
        || ah_calls[2] != flex
        || ah_calls[11 + split] != append_child
        || ah_calls[12 + split] != empty_div
        || in_layout.is_none()
    {
        return Err("AdvancedPermissions: builder helpers mismatched between layout and header".to_owned());
    }

    Ok(Targets {
        state_mut,
        expanded,
        state_size,
        advanced_page,
        advanced_header,
        simple_view_layout,
        perms_adapter,
        click,
        drop_slow,
        empty_div,
        flex,
        flex_col,
        items_center,
        gap,
        text,
        icon,
        set_id,
        append_child,
    })
}

fn drop_node(drop_slow: usize, mut node: usize) {
    if node == 0 {
        return;
    }
    // SAFETY: `node` is an owned leyline `Rc` box whose strong count sits at offset 0; when it reaches 0,
    // `drop_slow(&mut node)` runs its drop glue and releases the box.
    unsafe {
        let strong = node as *mut usize;
        let next = strong.read().saturating_sub(1);
        strong.write(next);
        if next == 0 {
            let slow: extern "C-unwind" fn(*mut usize) = std::mem::transmute(drop_slow);
            slow(&mut node);
        }
    }
}

fn make_clickable(targets: &Targets, node: &mut usize) {
    let Some((make_mut, click_field)) = targets.click else {
        return;
    };
    // SAFETY: `make_mut` is leyline's `Rc::make_mut` for an element and returns the element; the click
    // message is an `Option<Rc<dyn Any>>` at `click_field`, and Phoenix frees our Rc with its own allocator.
    unsafe {
        let make_mut: extern "C-unwind" fn(*mut usize) -> *mut u8 = std::mem::transmute(make_mut);
        let field = make_mut(node).add(click_field).cast::<[usize; 2]>();
        if (*field)[0] != 0 {
            return;
        }
        let rc = gpui::allocate(8, 24).cast::<u64>();
        if rc.is_null() {
            return;
        }
        rc.cast::<[u64; 3]>().write([1, 1, 0]);
        field.write([rc as usize, &MESSAGE as *const AnyVtable as usize]);
    }
}

extern "C-unwind" fn state_mut_detour(slot: *mut c_void) -> *mut u8 {
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut c_void) -> *mut u8 =
        unsafe { std::mem::transmute(STATE_MUT_TRAMP.load(Ordering::Acquire)) };
    let state = original(slot);
    if !state.is_null() {
        let addr = state as usize;
        if LAST_STATE.swap(addr, Ordering::AcqRel) != addr {
            let collapsed = settings_model::get_or("plugins.AdvancedPermissions.collapsedByDefault", false);
            SIMPLIFIED_OPEN.store(!collapsed, Ordering::Release);
        }
        if let Some(targets) = TARGETS.get()
            && settings_model::get_or("plugins.AdvancedPermissions.enabled", false)
        {
            // SAFETY: `state` is a valid `ChannelAccessState` and `expanded` is the bool its simple view reads.
            unsafe { state.add(targets.expanded).write(1) };
        }
    }
    state
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn advanced_page_detour(
    sret: *mut c_void,
    self_ptr: *mut c_void,
    window: *mut c_void,
    cx: *const u64,
) -> *mut c_void {
    if !cx.is_null() {
        // SAFETY: `cx` is `&mut Context<ChannelSettings>` whose `EntityId` sits at +8.
        let entity = unsafe { cx.add(1).read() };
        if entity != 0 {
            LAST_ENTITY.store(entity, Ordering::Release);
        }
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void, *const u64) -> *mut c_void =
        unsafe { std::mem::transmute(PAGE_TRAMP.load(Ordering::Acquire)) };
    original(sret, self_ptr, window, cx)
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct AnyElem([usize; 4]);

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn advanced_page_detour(self_ptr: *mut c_void, window: *mut c_void, cx: *const u64) -> AnyElem {
    if !cx.is_null() {
        // SAFETY: `cx` is `&mut Context<ChannelSettings>` whose `EntityId` sits at +8.
        let entity = unsafe { cx.add(1).read() };
        if entity != 0 {
            LAST_ENTITY.store(entity, Ordering::Release);
        }
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut c_void, *mut c_void, *const u64) -> AnyElem =
        unsafe { std::mem::transmute(PAGE_TRAMP.load(Ordering::Acquire)) };
    original(self_ptr, window, cx)
}

extern "C-unwind" fn advanced_header_detour(expanded: bool, theme: *const u8) -> usize {
    if settings_model::get_or("plugins.AdvancedPermissions.enabled", false)
        && let Some(targets) = TARGETS.get()
    {
        // SAFETY: `empty_div` takes no arguments and returns an owned leyline `Rc<Node>`.
        let empty_div: extern "C-unwind" fn() -> usize = unsafe { std::mem::transmute(targets.empty_div) };
        return empty_div();
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(bool, *const u8) -> usize =
        unsafe { std::mem::transmute(HEADER_TRAMP.load(Ordering::Acquire)) };
    original(expanded, theme)
}

extern "C-unwind" fn simple_view_layout_detour(props: *mut SimpleViewProps, theme: *const u8) -> usize {
    if settings_model::get_or("plugins.AdvancedPermissions.enabled", false)
        && !props.is_null()
        && !theme.is_null()
        && let Some(targets) = TARGETS.get()
    {
        let mode = settings_model::with_read(|values| {
            match values
                .get("plugins.AdvancedPermissions.simplifiedCard")
                .and_then(|v| v.as_str())
            {
                Some("show") => SimplifiedCard::Show,
                Some("collapse") => SimplifiedCard::Collapse,
                _ => SimplifiedCard::Hide,
            }
        });
        match mode {
            SimplifiedCard::Show => {}
            SimplifiedCard::Hide => {
                // SAFETY: `props` points to an initialized `SimpleViewProps` and `empty_div` / `drop_node`
                // match Phoenix's leyline element ABIs.
                unsafe {
                    let empty_div: extern "C-unwind" fn() -> usize = std::mem::transmute(targets.empty_div);
                    let old = (*props).private_card;
                    (*props).private_card = empty_div();
                    drop_node(targets.drop_slow, old);
                }
            }
            SimplifiedCard::Collapse => {
                // SAFETY: `props` points to an initialized `SimpleViewProps` and all resolved builder
                // targets match Phoenix's leyline element ABIs.
                unsafe {
                    let empty_div: extern "C-unwind" fn() -> usize = std::mem::transmute(targets.empty_div);
                    let flex: extern "C-unwind" fn(usize) -> usize = std::mem::transmute(targets.flex);
                    let flex_col: extern "C-unwind" fn(usize) -> usize = std::mem::transmute(targets.flex_col);
                    let items_center: extern "C-unwind" fn(usize) -> usize = std::mem::transmute(targets.items_center);
                    let gap: extern "C-unwind" fn(usize, f32) -> usize = std::mem::transmute(targets.gap);
                    let text: extern "C-unwind" fn(u16, u32, u32, *const SharedString, *const u8) -> usize =
                        std::mem::transmute(targets.text);
                    let icon: extern "C-unwind" fn(usize, *const IconProps) -> usize =
                        std::mem::transmute(targets.icon);
                    let set_id: extern "C-unwind" fn(usize, *const u8, usize) -> usize =
                        std::mem::transmute(targets.set_id);
                    let append: extern "C-unwind" fn(usize, usize) -> usize = std::mem::transmute(targets.append_child);

                    let old = (*props).private_card;
                    let open = SIMPLIFIED_OPEN.load(Ordering::Acquire);
                    let mut row = gap(items_center(flex(empty_div())), 8.0);
                    row = set_id(row, b"csp-simplified-toggle".as_ptr(), 21);
                    let title = SharedString::new("Simplified permissions");
                    row = append(row, text(TEXT_STYLE_TITLE, 1, 0, &title, theme));
                    let chevron = IconProps {
                        kind: ICON_KIND,
                        size: ICON_SIZE_PX,
                        color: theme.add(THEME_ICON_COLOR).cast::<u32>().read(),
                        zero: [0; 3],
                        icon_id: if open { ICON_CHEVRON_DOWN } else { ICON_CHEVRON_RIGHT },
                        flags: ICON_FLAGS,
                    };
                    row = append(row, icon(empty_div(), &chevron));
                    make_clickable(targets, &mut row);

                    let mut col = append(gap(flex_col(empty_div()), 12.0), row);
                    if open {
                        col = append(col, old);
                    } else {
                        drop_node(targets.drop_slow, old);
                    }
                    (*props).private_card = col;
                }
            }
        }
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut SimpleViewProps, *const u8) -> usize =
        unsafe { std::mem::transmute(LAYOUT_TRAMP.load(Ordering::Acquire)) };
    original(props, theme)
}

extern "C-unwind" fn perms_adapter_detour(window: usize, app: *mut c_void, handler: usize, message: *const [usize; 2]) {
    // SAFETY: the adapter receives `&Rc<dyn Any>` and our sentinel message uses `MESSAGE` as its vtable.
    let ours = unsafe { !message.is_null() && (*message)[1] == &MESSAGE as *const AnyVtable as usize };
    if ours {
        SIMPLIFIED_OPEN.fetch_xor(true, Ordering::AcqRel);
        let entity = LAST_ENTITY.load(Ordering::Acquire);
        if entity != 0 {
            Gpui::notify_entity(app, entity);
        } else {
            Gpui::notify_current_view(app);
        }
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, *mut c_void, usize, *const [usize; 2]) =
        unsafe { std::mem::transmute(ADAPTER_TRAMP.load(Ordering::Acquire)) };
    original(window, app, handler, message)
}

fn hookable(image: &Image, targets: &Targets) -> Result<(), String> {
    if image.arm64 {
        return Ok(());
    }
    forwards(image, targets.state_mut, 1)
        .and(forwards(image, targets.advanced_page, 4))
        .and(forwards(image, targets.advanced_header, 2))
        .and(forwards(image, targets.simple_view_layout, 2))
        .and(forwards(image, targets.perms_adapter, 4))
        .map_err(|refusal| refusal.describe("AdvancedPermissions: hook target"))
}

pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(targets) => targets,
        Err(err) => return err,
    };
    if let Err(refusal) = hookable(image, &targets) {
        return refusal;
    }
    let _ = TARGETS.set(targets);
    // SAFETY: each detour matches its target's ABI and forwards all arguments it reads.
    match unsafe {
        Hook::install_all(&[
            (
                targets.state_mut,
                state_mut_detour as *const () as usize,
                &STATE_MUT_TRAMP,
            ),
            (
                targets.advanced_page,
                advanced_page_detour as *const () as usize,
                &PAGE_TRAMP,
            ),
            (
                targets.advanced_header,
                advanced_header_detour as *const () as usize,
                &HEADER_TRAMP,
            ),
            (
                targets.simple_view_layout,
                simple_view_layout_detour as *const () as usize,
                &LAYOUT_TRAMP,
            ),
            (
                targets.perms_adapter,
                perms_adapter_detour as *const () as usize,
                &ADAPTER_TRAMP,
            ),
        ])
    } {
        Ok(()) => format!(
            "AdvancedPermissions: hooked state at {:#x} (expanded at +{:#x} of {:#x}), page at {:#x}, header at {:#x}, layout at {:#x}, adapter at {:#x}",
            targets.state_mut - image.base,
            targets.expanded,
            targets.state_size,
            targets.advanced_page - image.base,
            targets.advanced_header - image.base,
            targets.simple_view_layout - image.base,
            targets.perms_adapter - image.base,
        ),
        Err((at, err)) => format!("AdvancedPermissions: hook at {:#x} failed: {err}", at - image.base),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::arm64;

    const ARM64_INSTRUCTION: usize = 4;

    const PE: &[u8] = b"MZ";
    const ELF: &[u8] = b"\x7fELF";
    // ASM: mov ecx, imm32 and mov edx, imm32
    const PE_ARGUMENTS: [u8; 2] = [0xb9, 0xba];
    // ASM: mov edi, imm32 and mov esi, imm32
    const SYSV_ARGUMENTS: [u8; 2] = [0xbf, 0xbe];
    const GETTER: usize = 0x10;
    const FIRST_BOX: usize = 0x40;
    const BOX_STRIDE: usize = 0x60;
    const STATE: u32 = 0x160;
    const ALIGN: u32 = 8;
    // ASM: ret
    const ARM64_RET: u32 = 0xd65f_03c0;

    fn x86_code_with_boxes(header: &[u8], arguments: [u8; 2], boxes: &[&[u8]]) -> Vec<u8> {
        let mut code = vec![0xcc; FIRST_BOX + boxes.len() * BOX_STRIDE + BOX_WINDOW];
        code[..header.len()].copy_from_slice(header);
        for (i, body) in boxes.iter().enumerate() {
            let (call, callee) = (GETTER + i * 5, FIRST_BOX + i * BOX_STRIDE);
            let relative = (callee as i32 - (call + 5) as i32).to_le_bytes();
            // ASM: call callee
            code[call..call + 5].copy_from_slice(&[0xe8, relative[0], relative[1], relative[2], relative[3]]);
            let body = [&[arguments[0]][..], &body[..4], &[arguments[1]], &body[4..]].concat();
            code[callee..callee + body.len()].copy_from_slice(&body);
        }
        // ASM: ret
        code[GETTER + boxes.len() * 5] = 0xc3;
        code
    }

    // ASM: size and align as the two immediates, then call +0 and ret
    fn x86_box(size: u32, align: u32) -> Vec<u8> {
        [&size.to_le_bytes()[..], &align.to_le_bytes(), &[0xe8, 0, 0, 0, 0, 0xc3]].concat()
    }

    fn arm64_code_with_boxes(boxes: &[Vec<u32>]) -> Vec<u8> {
        let mut words = vec![arm64::NOP; (FIRST_BOX + boxes.len() * BOX_STRIDE + BOX_WINDOW) / ARM64_INSTRUCTION];
        for (i, body) in boxes.iter().enumerate() {
            let (call, callee) = (GETTER + i * ARM64_INSTRUCTION, FIRST_BOX + i * BOX_STRIDE);
            // ASM: bl callee
            words[call / ARM64_INSTRUCTION] = 0x9400_0000 | ((callee - call) / ARM64_INSTRUCTION) as u32;
            let first = callee / ARM64_INSTRUCTION;
            words[first..first + body.len()].copy_from_slice(body);
        }
        words[GETTER / ARM64_INSTRUCTION + boxes.len()] = ARM64_RET;
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    // ASM: mov w0, #size, mov w1, #align, bl +0 and ret
    fn arm64_box(size: u16, align: u16) -> Vec<u32> {
        vec![
            arm64::encode_movz(0, size, false).unwrap(),
            arm64::encode_movz(1, align, false).unwrap(),
            0x9400_0000,
            ARM64_RET,
        ]
    }

    fn state_size(code: &[u8], arm64: bool, boxes: usize) -> Result<usize, String> {
        let mut image = Image::new(code.as_ptr() as usize, code.len());
        image.arm64 = arm64;
        let calls = if arm64 { ARM64_INSTRUCTION } else { 5 };
        locate_state_size(&image, image.base + GETTER, image.base + GETTER + boxes * calls)
    }

    #[test]
    fn state_size_takes_the_one_box_allocation_on_each_abi() {
        let boxed = x86_box(STATE, ALIGN);
        assert_eq!(
            state_size(&x86_code_with_boxes(PE, PE_ARGUMENTS, &[&boxed]), false, 1),
            Ok(0x160)
        );
        assert_eq!(
            state_size(&x86_code_with_boxes(ELF, SYSV_ARGUMENTS, &[&boxed]), false, 1),
            Ok(0x160)
        );
        assert_eq!(
            state_size(&arm64_code_with_boxes(&[arm64_box(0x160, 8)]), true, 1),
            Ok(0x160)
        );
        assert_eq!(
            state_size(&x86_code_with_boxes(PE, PE_ARGUMENTS, &[&boxed, &boxed]), false, 2),
            Ok(0x160)
        );
    }

    #[test]
    fn state_size_refuses_no_box_and_two_different_boxes() {
        let refusal = |count: usize| Err(format!("state allocation size not unique ({count} sizes)"));
        let boxed = x86_box(STATE, ALIGN);
        assert_eq!(
            state_size(&x86_code_with_boxes(PE, SYSV_ARGUMENTS, &[&boxed]), false, 1),
            refusal(0)
        );
        assert_eq!(
            state_size(&x86_code_with_boxes(ELF, PE_ARGUMENTS, &[&boxed]), false, 1),
            refusal(0)
        );
        let other = x86_box(0x180, ALIGN);
        assert_eq!(
            state_size(&x86_code_with_boxes(PE, PE_ARGUMENTS, &[&boxed, &other]), false, 2),
            refusal(2)
        );
        assert_eq!(
            state_size(
                &arm64_code_with_boxes(&[arm64_box(0x160, 8), arm64_box(0x180, 8)]),
                true,
                2
            ),
            refusal(2)
        );
    }

    #[test]
    fn valid_box_refuses_each_bad_size_and_align() {
        assert_eq!(valid_box(Some(0x160), Some(8)), Some(0x160));
        assert_eq!(valid_box(Some(0x10000), Some(16)), Some(0x10000));
        assert_eq!(valid_box(None, Some(8)), None);
        assert_eq!(valid_box(Some(0x160), None), None);
        assert_eq!(valid_box(Some(0x160), Some(0)), None);
        assert_eq!(valid_box(Some(0x160), Some(3)), None);
        assert_eq!(valid_box(Some(0x160), Some(32)), None);
        assert_eq!(valid_box(Some(0x164), Some(8)), None);
        assert_eq!(valid_box(Some(0), Some(8)), None);
        assert_eq!(valid_box(Some(0x10010), Some(16)), None);
        assert_eq!(valid_box(Some(u64::MAX), Some(8)), None);
    }

    #[test]
    fn box_size_refuses_a_bad_box_and_a_branch_before_the_call() {
        let code = x86_code_with_boxes(PE, PE_ARGUMENTS, &[&x86_box(0x164, ALIGN)]);
        let image = Image::new(code.as_ptr() as usize, code.len());
        assert_eq!(box_size(&image, image.base + FIRST_BOX), None);
        // ASM: mov ecx, 0x160, mov edx, 8, then jmp short +0
        let body = [&STATE.to_le_bytes()[..], &ALIGN.to_le_bytes(), &[0xeb, 0x00]].concat();
        let code = x86_code_with_boxes(PE, PE_ARGUMENTS, &[&body]);
        let image = Image::new(code.as_ptr() as usize, code.len());
        assert_eq!(box_size(&image, image.base + FIRST_BOX), None);
        let code = arm64_code_with_boxes(&[arm64_box(0x160, 3)]);
        let mut image = Image::new(code.as_ptr() as usize, code.len());
        image.arm64 = true;
        assert_eq!(box_size(&image, image.base + FIRST_BOX), None);
    }

    #[test]
    fn box_size_forgets_an_argument_written_again_before_the_call() {
        // ASM: mov ecx, 0x160, mov edx, 8, mov rcx, rsi, then call +0 and ret
        let body = [
            &STATE.to_le_bytes()[..],
            &ALIGN.to_le_bytes(),
            &[0x48, 0x89, 0xf1, 0xe8, 0, 0, 0, 0, 0xc3],
        ]
        .concat();
        let code = x86_code_with_boxes(PE, PE_ARGUMENTS, &[&body]);
        assert_eq!(
            state_size(&code, false, 1),
            Err("state allocation size not unique (0 sizes)".to_owned())
        );
        // ASM: mov edi, 0x160, mov esi, 8, xor esi, esi, then call +0 and ret
        let body = [
            &STATE.to_le_bytes()[..],
            &ALIGN.to_le_bytes(),
            &[0x31, 0xf6, 0xe8, 0, 0, 0, 0, 0xc3],
        ]
        .concat();
        let code = x86_code_with_boxes(ELF, SYSV_ARGUMENTS, &[&body]);
        assert_eq!(
            state_size(&code, false, 1),
            Err("state allocation size not unique (0 sizes)".to_owned())
        );
        // ASM: mov w0, #0x160, mov w1, #8, mov x0, x19, then bl +0 and ret
        let body = vec![
            arm64::encode_movz(0, 0x160, false).unwrap(),
            arm64::encode_movz(1, 8, false).unwrap(),
            0xaa13_03e0,
            0x9400_0000,
            ARM64_RET,
        ];
        let code = arm64_code_with_boxes(&[body]);
        assert_eq!(
            state_size(&code, true, 1),
            Err("state allocation size not unique (0 sizes)".to_owned())
        );
    }

    #[test]
    fn locates_channel_permissions_hooks() {
        use crate::utils::pins::{Address, Offset, Pins, Size};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let targets = locate(&image).unwrap();
            if !image.arm64 {
                forwards(&image, targets.state_mut, 1)
                    .and(forwards(&image, targets.advanced_page, 4))
                    .and(forwards(&image, targets.advanced_header, 2))
                    .and(forwards(&image, targets.simple_view_layout, 2))
                    .and(forwards(&image, targets.perms_adapter, 4))
                    .unwrap_or_else(|refusal| panic!("{}", refusal.describe(variable)));
            }
            let at = |addr: usize| Address(addr - image.base);
            let mut pins = Pins::open(&image, "advanced_permissions");
            pins.pin("state_mut", Some(at(targets.state_mut)));
            pins.pin("expanded_offset", Some(Offset(targets.expanded)));
            pins.pin("state_size", Some(Size(targets.state_size)));
            pins.pin("advanced_page", Some(at(targets.advanced_page)));
            pins.pin("advanced_header", Some(at(targets.advanced_header)));
            pins.pin("simple_view_layout", Some(at(targets.simple_view_layout)));
            pins.pin("perms_adapter", Some(at(targets.perms_adapter)));
            pins.pin("make_mut", targets.click.map(|(make_mut, _)| at(make_mut)));
            pins.pin("click_offset", targets.click.map(|(_, field)| Offset(field)));
            pins.pin("drop_slow", Some(at(targets.drop_slow)));
            pins.pin("empty_div", Some(at(targets.empty_div)));
            pins.pin("flex", Some(at(targets.flex)));
            pins.pin("flex_col", Some(at(targets.flex_col)));
            pins.pin("items_center", Some(at(targets.items_center)));
            pins.pin("gap", Some(at(targets.gap)));
            pins.pin("text", Some(at(targets.text)));
            pins.pin("icon", Some(at(targets.icon)));
            pins.pin("set_id", Some(at(targets.set_id)));
            pins.pin("append_child", Some(at(targets.append_child)));
        }
    }
}
