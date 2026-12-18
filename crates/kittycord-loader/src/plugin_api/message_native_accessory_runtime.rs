//! Host factory widgets in the same ordered Leyline list as native message
//! accessories, after verifying the host layout and calling convention.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Code, InstructionInfoFactory, Mnemonic, OpKind, Register};

use crate::components::gpui::{self, Gpui};
use crate::patches::better_activities;
use crate::plugin_api::extensions::{self, ExtensionEntry};
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Slots};

#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
use super::super::popover_bar;
use super::super::{
    HeaderDecorations, ROW_ID_SLOTS, RowIds, RowKind, accessory_index, extract_row_ids, node_control_id,
    render_accessory_in, render_header_decorations, rendered_message_content, row_message_arc,
};
use super::{
    instructions, locate_leyline_children, locate_leyline_native_view, locate_native_accessory_collection,
    locate_typed_leyline_view,
};
use crate::plugin_api::message_accessories;

type Allocate = unsafe extern "C-unwind" fn(size: usize, align: usize) -> *mut u8;
type DropRawVector = unsafe extern "C-unwind" fn(*mut NativeVector, usize, usize);
type EmptyBox = unsafe extern "C-unwind" fn() -> usize;
type UniqueBox = unsafe extern "C-unwind" fn(*mut usize) -> *mut u8;
type AppendChild = unsafe extern "C-unwind" fn(*mut u8, *const [usize; 4]);
type PushChild = unsafe extern "C-unwind" fn(usize, *const [usize; 4]) -> usize;

enum BoxBuilder {
    Unique(UniqueBox, AppendChild),
    Push(PushChild),
}

struct ReleaseBuffer(DropRawVector);

impl ReleaseBuffer {
    unsafe fn free(&self, memory: *mut u8, capacity: usize, size: usize, align: usize) {
        let mut storage = NativeVector {
            capacity,
            items: memory.cast(),
            len: 0,
        };
        // SAFETY: the caller transfers host-owned storage of this layout and has moved out any items.
        unsafe { (self.0)(&mut storage, align, size) };
    }
}

struct Targets {
    allocate: Allocate,
    release: ReleaseBuffer,
    empty_box: EmptyBox,
    box_builder: BoxBuilder,
    render_empty: usize,
    vtable: [usize; 10],
    child_tag: usize,
    empty_weak: usize,
    visible: usize,
    body_message: usize,
}

static TARGETS: OnceLock<Targets> = OnceLock::new();
static COLLECT: AtomicUsize = AtomicUsize::new(0);

struct RowScope {
    row: *const u8,
    controls: Option<Rc<Cell<usize>>>,
}

thread_local! {
    static ROW: Cell<*mut RowScope> = const { Cell::new(ptr::null_mut()) };
}

struct Restore(*mut RowScope);
impl Drop for Restore {
    fn drop(&mut self) {
        ROW.with(|current| current.set(self.0));
    }
}

pub(super) fn during_row<T>(row: *const u8, render: impl FnOnce() -> T) -> (T, Option<Rc<Cell<usize>>>) {
    if COLLECT.load(Ordering::Acquire) == 0 || !extensions::has_visible_slot(RowKind::Accessory.slot()) {
        return (render(), None);
    }

    let mut scope = RowScope { row, controls: None };
    let previous = ROW.with(|current| current.replace(&mut scope));
    let restore = Restore(previous);
    let result = render();
    drop(restore);
    (result, scope.controls)
}

#[repr(C)]
struct NativeVector {
    capacity: usize,
    items: *mut usize,
    len: usize,
}

struct AccessoryView {
    entry: ExtensionEntry,
    row: RowIds,
    controls: Rc<Cell<usize>>,
    places: RefCell<Vec<Option<&'static str>>>,
}

enum HostedContent {
    Accessory(AccessoryView),
    Decorations(HeaderDecorations),
    #[cfg(any(
        all(target_arch = "x86_64", any(windows, target_os = "linux")),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    Nickname(Vec<crate::plugin_api::nickname_icons::Icon>),
    #[cfg(any(
        all(target_arch = "x86_64", any(windows, target_os = "linux")),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    Popover(Vec<ExtensionEntry>, RowIds),
}

#[repr(C)]
struct HostedView {
    identity: [usize; 4],
    content: *mut HostedContent,
}

#[repr(C)]
struct RcView {
    strong: usize,
    weak: usize,
    view: HostedView,
}

unsafe extern "C-unwind" fn drop_view(view: *mut HostedView) {
    // SAFETY: Leyline drops the payload once after the last strong reference.
    // The entity ID is borrowed; only the plugin content is owned.
    unsafe {
        drop(Box::from_raw((*view).content));
    }
}

// The native implementation borrows an erased event and updates its concrete
// hosted view. Plugin controls handle events through their GPUI listeners.
extern "C-unwind" fn ignore_hosted_event(_view: *mut HostedView, _event: *const c_void, _app: *mut c_void) {}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_accessory_render_entry",
    ".p2align 2",
    "_eq_accessory_render_entry:",
    "mov x3, x2",
    "mov x2, x1",
    "mov x1, x0",
    "mov x0, x8",
    "b _eq_accessory_render",
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_accessory_render_entry();
}

#[cfg_attr(target_arch = "aarch64", unsafe(no_mangle))]
unsafe extern "C-unwind" fn eq_accessory_render(
    out: *mut [u64; 4],
    view: *const HostedView,
    layout: *mut c_void,
    context: *mut c_void,
) -> *mut [u64; 4] {
    let targets = TARGETS.get().unwrap();
    // SAFETY: the verified native null-renderer branch consumes LayoutArgs,
    // leaves None in the output, and never inspects the entity words.
    let empty = [0usize; 5];
    unsafe {
        #[cfg(not(target_arch = "aarch64"))]
        {
            let native: unsafe extern "C-unwind" fn(
                *mut [u64; 4],
                *const [usize; 5],
                *mut c_void,
                *mut c_void,
            ) -> *mut [u64; 4] = std::mem::transmute(targets.render_empty);
            native(out, &empty, layout, context);
        }
        #[cfg(target_arch = "aarch64")]
        crate::utils::arm64::call_sret(
            targets.render_empty,
            out.cast(),
            [
                empty.as_ptr() as usize,
                layout as usize,
                context as usize,
                0,
                0,
                0,
                0,
                0,
            ],
        );
    }
    // SAFETY: Leyline retains the Rc for the duration of the render call.
    let state = unsafe { &*(*view).content };
    let g = Gpui;
    let state = match state {
        HostedContent::Accessory(state) => state,
        #[cfg(any(
            all(target_arch = "x86_64", any(windows, target_os = "linux")),
            all(target_os = "macos", target_arch = "aarch64")
        ))]
        HostedContent::Nickname(icons) => {
            g.into_any(crate::plugin_api::nickname_icons::render_icons(&g, icons), out.cast());
            return out;
        }
        #[cfg(any(
            all(target_arch = "x86_64", any(windows, target_os = "linux")),
            all(target_os = "macos", target_arch = "aarch64")
        ))]
        HostedContent::Popover(entries, row) => {
            g.into_any(popover_bar(&g, entries, *row), out.cast());
            return out;
        }
        HostedContent::Decorations(decorations) => {
            g.into_any(render_header_decorations(&g, decorations), out.cast());
            return out;
        }
    };
    let control = Cell::new(0);
    let next = || {
        let index = control.replace(control.get() + 1);
        let mut places = state.places.borrow_mut();
        if let Some(place) = places.get(index) {
            return *place;
        }
        let row_slot = state.row.message as usize % ROW_ID_SLOTS;
        let position = state.controls.replace(state.controls.get() + 1);
        let place = node_control_id(row_slot, position);
        places.push(place);
        place
    };
    let node = render_accessory_in(&g, g.div(), &state.entry, state.row, &next);
    g.into_any(node, out.cast());
    out
}

struct PreparedView {
    memory: NonNull<RcView>,
    identity: [usize; 4],
    content: Option<Box<HostedContent>>,
}

impl Drop for PreparedView {
    fn drop(&mut self) {
        if self.content.is_some() {
            let targets = TARGETS.get().unwrap();
            // SAFETY: this backing memory was never handed to the host.
            unsafe {
                targets.release.free(
                    self.memory.as_ptr().cast(),
                    1,
                    size_of::<RcView>(),
                    align_of::<RcView>(),
                );
            }
        }
    }
}

impl PreparedView {
    fn new(content: HostedContent, workspace: usize, targets: &Targets) -> Option<Self> {
        // SAFETY: the host allocator owns allocations freed by Leyline.
        let memory =
            unsafe { NonNull::new((targets.allocate)(size_of::<RcView>(), align_of::<RcView>()).cast::<RcView>())? };
        Some(Self {
            memory,
            identity: [workspace, targets.empty_weak, 0, 0],
            content: Some(Box::new(content)),
        })
    }

    fn into_node(self, targets: &Targets) -> usize {
        // SAFETY: the native constructor creates an owned Leyline box.
        self.append_to(unsafe { (targets.empty_box)() }, targets)
    }

    fn append_to(mut self, mut node: usize, targets: &Targets) -> usize {
        let view = RcView {
            strong: 1,
            weak: 1,
            view: HostedView {
                identity: self.identity,
                content: Box::into_raw(self.content.take().unwrap()),
            },
        };
        // SAFETY: the verified native child is a tag followed by its Rc data
        // and vtable. Append moves that ownership into the fresh Leyline box.
        unsafe {
            self.memory.as_ptr().write(view);
            let child = [
                targets.child_tag,
                self.memory.as_ptr() as usize,
                targets.vtable.as_ptr() as usize,
                0,
            ];
            match targets.box_builder {
                BoxBuilder::Unique(make_unique, append) => {
                    let box_ptr = make_unique(&mut node);
                    append(box_ptr, &child);
                    node
                }
                BoxBuilder::Push(push) => push(node, &child),
            }
        }
    }
}

#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn append_nickname_icons(node: usize, icons: Vec<crate::plugin_api::nickname_icons::Icon>) -> usize {
    append_view(node, HostedContent::Nickname(icons))
}

#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn append_view(node: usize, content: HostedContent) -> usize {
    let Some(targets) = TARGETS.get() else { return node };
    let workspace = std::num::NonZeroU64::new(crate::patches::open_channel::workspace_accessory_id())
        .or_else(|| std::num::NonZeroU64::new(gpui::workspace_id()));
    let Some(workspace) = workspace else { return node };
    let Some(view) = PreparedView::new(content, workspace.get() as usize, targets) else {
        return node;
    };
    view.append_to(node, targets)
}

#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn hosts_views() -> bool {
    TARGETS.get().is_some()
}

#[cfg(any(
    all(target_arch = "x86_64", any(windows, target_os = "linux")),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn append_popover_buttons(node: usize, entries: Vec<ExtensionEntry>, row: RowIds) -> usize {
    append_view(node, HostedContent::Popover(entries, row))
}

pub(crate) fn decorations_box(decorations: HeaderDecorations, fill: impl FnOnce(usize) -> usize) -> Option<usize> {
    let targets = TARGETS.get()?;
    let workspace = std::num::NonZeroU64::new(crate::patches::open_channel::workspace_accessory_id())
        .or_else(|| std::num::NonZeroU64::new(gpui::workspace_id()))?;
    let view = PreparedView::new(
        HostedContent::Decorations(decorations),
        workspace.get() as usize,
        targets,
    )?;
    // SAFETY: the native constructor creates an owned Leyline box.
    let node = fill(unsafe { (targets.empty_box)() });
    Some(view.append_to(node, targets))
}

extern "C-unwind" fn collect(registry: *mut c_void, capture: *const u8) {
    // SAFETY: installed only for a two-argument native dispatcher.
    let original: extern "C-unwind" fn(*mut c_void, *const u8) =
        unsafe { std::mem::transmute(COLLECT.load(Ordering::Acquire)) };
    let scope = ROW.with(|active| active.replace(ptr::null_mut()));
    let _restore = Restore(scope);
    original(registry, capture);
    if !scope.is_null() {
        // SAFETY: this call is nested inside during_row on the UI thread.
        unsafe { place_widgets(&mut *scope, capture) };
    }
}

unsafe fn place_widgets(scope: &mut RowScope, capture: *const u8) {
    if scope.controls.is_some() || capture.is_null() || !gpui::is_ready() {
        return;
    }
    let targets = TARGETS.get().unwrap();
    let Some(message_arc) = row_message_arc(scope.row) else {
        return;
    };
    // SAFETY: the collector's capture starts with a pointer to the native body
    // context. Its first word points at the verified body descriptor.
    let context = unsafe { capture.cast::<*const *const u8>().read() };
    if context.is_null() {
        return;
    }
    let body = unsafe { context.read() };
    if body.is_null() {
        return;
    }
    // The embed callback reads this message field. Confirm the exact native
    // reference before touching the vector, since previews also use the collector.
    let message = unsafe { body.add(targets.body_message).cast::<*const u8>().read() };
    if message != message_arc && message != unsafe { message_arc.add(2 * size_of::<usize>()) } {
        return;
    }
    let (message, channel) = extract_row_ids(scope.row);
    if message == 0 || channel == 0 {
        return;
    }
    let overrides = crate::api::state::message_override(message);
    if overrides
        .as_ref()
        .is_some_and(|row| row.hidden || (row.deleted && row.collapsed && !row.collapsed_expanded))
    {
        return;
    }
    let msg_id = message.to_string();
    let channel_id = channel.to_string();
    let row = RowIds {
        message,
        channel,
        author: crate::api::state::message_author(&channel_id, &msg_id)
            .and_then(|id| id.parse().ok())
            .unwrap_or_default(),
    };
    let [registered] = extensions::visible_matching([RowKind::Accessory.slot()], message_accessories::is_factory);
    let resolved = message_accessories::resolve(channel, message, registered, || {
        overrides
            .as_ref()
            .and_then(|row| row.content.clone())
            .or_else(|| rendered_message_content(scope.row))
    });
    let total = resolved.iter().filter(|child| child.entry.is_some()).count();
    if total == 0 {
        return;
    }

    // SAFETY: the verified collector passes the visible native Vec<Rc<Box>>
    // by mutable reference at this offset and has finished filling it.
    let vector = unsafe { capture.add(targets.visible).cast::<*mut NativeVector>().read().as_mut() };
    let Some(vector) = vector else { return };
    let Some(new_len) = vector.len.checked_add(total) else {
        return;
    };
    let Some(bytes) = new_len
        .checked_mul(size_of::<usize>())
        .filter(|&bytes| bytes <= isize::MAX as usize)
    else {
        return;
    };
    let Some(old_bytes) = vector
        .capacity
        .checked_mul(size_of::<usize>())
        .filter(|&bytes| bytes <= isize::MAX as usize)
    else {
        return;
    };
    if vector.items.is_null() || vector.len > vector.capacity {
        return;
    }

    enum Item {
        Original(usize),
        Widget(PreparedView),
        Empty,
    }
    let workspace = std::num::NonZeroU64::new(crate::patches::open_channel::workspace_accessory_id())
        .or_else(|| std::num::NonZeroU64::new(gpui::workspace_id()));
    let Some(workspace) = workspace else {
        return;
    };
    let controls = Rc::new(Cell::new(0));
    let mut order: Vec<_> = (0..vector.len).map(Item::Original).collect();
    for child in resolved {
        let index = accessory_index(order.len(), child.position);
        let item = if let Some(entry) = child.entry {
            let content = AccessoryView {
                entry,
                row,
                controls: Rc::clone(&controls),
                places: RefCell::default(),
            };
            let Some(view) = PreparedView::new(HostedContent::Accessory(content), workspace.get() as usize, targets)
            else {
                return;
            };
            Item::Widget(view)
        } else {
            Item::Empty
        };
        order.insert(index, item);
    }

    // SAFETY: the host owns both vector allocations. Move the existing Rc
    // pointers without dropping them, omit placeholders, and release only the
    // old storage after initializing the replacement.
    unsafe {
        let new_items = (targets.allocate)(bytes, align_of::<usize>()).cast::<usize>();
        if new_items.is_null() {
            return;
        }
        let mut out = new_items;
        for item in order {
            let node = match item {
                Item::Original(index) => vector.items.add(index).read(),
                Item::Widget(view) => view.into_node(targets),
                Item::Empty => continue,
            };
            out.write(node);
            out = out.add(1);
        }
        if old_bytes != 0 {
            targets.release.free(
                vector.items.cast(),
                vector.capacity,
                size_of::<usize>(),
                align_of::<usize>(),
            );
        }
        *vector = NativeVector {
            capacity: new_len,
            items: new_items,
            len: new_len,
        };
    }
    scope.controls = Some(controls);
}

fn observer_uses_entity_id(image: &Image, observer: usize) -> bool {
    // This vtable slot subscribes through an App helper. The Win64 thunk
    // passes the carrier in RDX. Before the helper's first call it must only
    // read the two words of EntityId, without storing the carrier pointer.
    let Some(thunk) = instructions(image, observer, 32) else {
        return false;
    };
    let Some(jump) = thunk.iter().find(|ins| ins.mnemonic() == Mnemonic::Jmp) else {
        return false;
    };
    if jump.code() != Code::Jmp_rel32_64
        || !thunk.iter().take_while(|ins| ins.ip() < jump.ip()).any(|ins| {
            matches!(ins.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64)
                && ins.op0_register() == Register::RDX
                && ins.op1_kind() == OpKind::Register
                && ins.op1_register() == Register::RCX
        })
    {
        return false;
    }
    let Some(body) = instructions(image, jump.near_branch_target() as usize, 112) else {
        return false;
    };
    let mut info = InstructionInfoFactory::new();
    let mut offsets = Vec::new();
    for ins in body.iter().take_while(|ins| ins.mnemonic() != Mnemonic::Call) {
        if !info
            .info(ins)
            .used_registers()
            .iter()
            .any(|used| used.register().full_register() == Register::RDX)
        {
            continue;
        }
        if ins.code() != Code::Mov_r32_rm32
            || ins.memory_base() != Register::RDX
            || ins.memory_index() != Register::None
        {
            return false;
        }
        offsets.push(ins.memory_displacement64());
    }
    offsets.as_slice() == [0, 4]
}

fn unix_observer_accepts_empty_weak(image: &Image, observer: usize, abi: Abi) -> bool {
    if abi == Abi::Arm64 {
        return arm64_observer_accepts_empty_weak(image, observer);
    }
    let Some(thunk) = instructions(image, observer, 32) else {
        return false;
    };
    let Some(jump) = thunk.iter().find(|ins| ins.mnemonic() == Mnemonic::Jmp) else {
        return false;
    };
    let Some(target) = image.branch_target(jump, Slots::InImage) else {
        return false;
    };
    if !thunk.iter().take_while(|ins| ins.ip() < jump.ip()).any(|ins| {
        ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == Register::RSI && ins.op1_register() == Register::RDI
    }) {
        return false;
    }
    let Some(body) = instructions(image, target, 112) else {
        return false;
    };
    let Some(call) = body.iter().find(|ins| ins.mnemonic() == Mnemonic::Call) else {
        return false;
    };
    let mut info = InstructionInfoFactory::new();
    let reads = body
        .iter()
        .take_while(|ins| ins.ip() < call.ip())
        .filter(|ins| {
            info.info(ins)
                .used_registers()
                .iter()
                .any(|reg| reg.register().full_register() == Register::RSI)
        })
        .collect::<Vec<_>>();
    if !matches!(reads.as_slice(), [low, high] if [low, high].into_iter().zip([0, 4]).all(|(ins, offset)| {
        ins.code() == Code::Mov_r32_rm32 && ins.memory_base() == Register::RSI
            && ins.memory_index() == Register::None && ins.memory_displacement64() == offset
    })) {
        return false;
    }
    let Some(clone) = image
        .branch_target(call, Slots::InImage)
        .and_then(|target| instructions(image, target, 60))
    else {
        return false;
    };
    let frame = match clone.as_slice() {
        [push, set, ..]
            if push.mnemonic() == Mnemonic::Push
                && push.op0_register() == Register::RBP
                && set.mnemonic() == Mnemonic::Mov
                && set.op0_register() == Register::RBP
                && set.op1_register() == Register::RSP =>
        {
            2
        }
        _ => 0,
    };
    let Some([identity, load, compare, empty, increment, _, copy]) = clone[frame..].first_chunk::<7>() else {
        return false;
    };
    let weak = load.op0_register();
    identity.mnemonic() == Mnemonic::Movsd
        && identity.memory_base() == Register::RSI
        && identity.memory_displacement64() == 0
        && load.code() == Code::Mov_r64_rm64
        && load.memory_base() == Register::RSI
        && load.memory_displacement64() == 8
        && compare.code() == Code::Cmp_rm64_imm8
        && compare.op0_register() == weak
        && compare.immediate8to64() == -1
        && empty.mnemonic() == Mnemonic::Je
        && empty.near_branch_target() == copy.ip()
        && increment.mnemonic() == Mnemonic::Inc
        && increment.has_lock_prefix()
        && increment.memory_base() == weak
        && increment.memory_displacement64() == 8
        && copy.mnemonic() == Mnemonic::Movlps
        && copy.memory_base() == Register::RDI
}

fn arm64_observer_accepts_empty_weak(image: &Image, observer: usize) -> bool {
    use crate::utils::arm64::{Addressing, Ins, decode};

    let code = |start, bytes| {
        Some(
            image
                .read(start, bytes)?
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(index, &word)| decode(u32::from_le_bytes(word), start + index * 4))
                .collect::<Vec<_>>(),
        )
    };
    let Some(thunk) = code(observer, 32) else { return false };
    let Some(branch) = thunk.iter().position(|ins| matches!(ins, Ins::B(_))) else {
        return false;
    };
    let Ins::B(target) = thunk[branch] else { return false };
    if !thunk[..branch].contains(&Ins::MovReg { rd: 1, rm: 0 }) {
        return false;
    }
    let Some(body) = code(target, 112) else { return false };
    let Some(call_index) = body.iter().position(|ins| matches!(ins, Ins::Bl(_))) else {
        return false;
    };
    let Ins::Bl(clone_target) = body[call_index] else {
        return false;
    };
    if !matches!(
        body.get(call_index.wrapping_sub(3)..call_index),
        Some([
            Ins::LoadPair {
                rn: 1,
                offset: 0,
                size: 4,
                mode: Addressing::Offset,
                simd: false,
                ..
            },
            Ins::Add {
                rd: 8,
                rn: 31,
                flags: false,
                ..
            },
            Ins::MovReg { rd: 0, rm: 1 },
        ])
    ) {
        return false;
    }
    let Some(clone) = code(clone_target, 56) else {
        return false;
    };
    let [
        Ins::Load {
            rn: 0,
            offset: 0,
            size: 8,
            simd: true,
            ..
        },
        Ins::Load {
            rt: weak,
            rn: 0,
            offset: 8,
            size: 8,
            simd: false,
            ..
        },
        Ins::Add {
            rd: 31,
            rn,
            imm: 1,
            flags: true,
        },
        Ins::BCond { cond: 0, target: empty },
        ..,
    ] = clone.as_slice()
    else {
        return false;
    };
    let Some(empty_index) = empty.checked_sub(clone_target).map(|distance| distance / 4) else {
        return false;
    };
    *weak == *rn
        && empty_index > 4
        && matches!(clone.get(empty_index..empty_index + 5), Some([
        Ins::Store { rn: 8, offset: 0, size: 8, simd: true, .. },
        Ins::Load { rn: 0, offset: 16, size: 16, simd: true, .. },
        Ins::Store { rn: 8, offset: 16, size: 16, simd: true, .. },
        Ins::Store { rt, rn: 8, offset: 8, size: 8, simd: false, .. },
        Ins::Ret,
    ]) if rt == weak)
}

fn raw_vector_drop(image: &Image, collect: usize, abi: Abi) -> Result<usize, String> {
    use crate::utils::arm64::{Ins, decode};
    use crate::utils::image::{Survivors, choose};

    let (start, end) = image
        .function_bounds(collect)
        .ok_or("accessory collector bounds missing")?;
    let mut candidates = Vec::new();
    if image.arm64 {
        let code = |from, to| {
            Some(
                image
                    .read(from, to - from)?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .enumerate()
                    .map(|(i, &bytes)| decode(u32::from_le_bytes(bytes), from + i * 4))
                    .collect::<Vec<_>>(),
            )
        };
        let body = code(start, end).ok_or("accessory collector unreadable")?;
        for seq in body.windows(3) {
            let [Ins::Mov { rd: 1, imm: 8 }, Ins::Mov { rd: 2, imm: 16 }, Ins::Bl(drop)] = *seq else {
                continue;
            };
            let Some((from, to)) = image
                .function_bounds(drop)
                .filter(|&(from, to)| from == drop && to - from < 0x80)
            else {
                continue;
            };
            let Some(code) = code(from, to) else { continue };
            // RawVec drops only its buffer: read capacity and pointer, then tail-call deallocation.
            if code.iter().any(|ins| {
                matches!(
                    ins,
                    Ins::Cbz {
                        rt: 2,
                        nonzero: false,
                        ..
                    }
                )
            }) && code.iter().any(|ins| {
                matches!(
                    ins,
                    Ins::Load {
                        rn: 0,
                        offset: 0,
                        size: 8,
                        simd: false,
                        ..
                    }
                )
            }) && code.iter().any(|ins| {
                matches!(
                    ins,
                    Ins::Load {
                        rt: 0,
                        rn: 0,
                        offset: 8,
                        size: 8,
                        simd: false,
                        ..
                    }
                )
            }) && code
                .iter()
                .any(|ins| matches!(ins, Ins::B(target) if !(from..to).contains(target)))
            {
                candidates.push(drop);
            }
        }
    } else {
        let (vector, align_arg, size_arg) = match abi {
            Abi::Win64 => (Register::RCX, Register::RDX, Register::R8),
            Abi::SysV | Abi::Arm64 => (Register::RDI, Register::RSI, Register::RDX),
        };
        let body = instructions(image, start, end - start).ok_or("accessory collector unreadable")?;
        for seq in body.windows(3) {
            let [align, size, call] = seq else { continue };
            let argument = |ins: &iced_x86::Instruction, reg: Register, value| {
                ins.code() == Code::Mov_r32_imm32
                    && ins.op0_register().full_register() == reg
                    && ins.immediate32() == value
            };
            if !argument(align, align_arg, 8) || !argument(size, size_arg, 16) || call.mnemonic() != Mnemonic::Call {
                continue;
            }
            let Some(drop) = image.branch_target(call, Slots::InImage) else {
                continue;
            };
            let Some((from, to)) = image
                .function_bounds(drop)
                .filter(|&(from, to)| from == drop && to - from < 0x80)
            else {
                continue;
            };
            let Some(code) = instructions(image, from, to - from) else {
                continue;
            };
            if code
                .iter()
                .any(|ins| ins.mnemonic() == Mnemonic::Imul && ins.op1_register() == size_arg)
                && code.iter().any(|ins| {
                    ins.code() == Code::Mov_r64_rm64 && ins.memory_base() == vector && ins.memory_displacement64() == 0
                })
                && code.iter().any(|ins| {
                    ins.code() == Code::Mov_r64_rm64
                        && ins.op0_register() == vector
                        && ins.memory_base() == vector
                        && ins.memory_displacement64() == 8
                })
                && code.iter().any(|ins| {
                    ins.mnemonic() == Mnemonic::Jmp
                        && (ins.is_ip_rel_memory_operand()
                            || ins.code() == Code::Jmp_rel32_64
                                && !(from..to).contains(&(ins.near_branch_target() as usize)))
                })
            {
                candidates.push(drop);
            }
        }
    }
    choose(candidates, Survivors::Agree, Ok).named("Leyline RawVec buffer cleanup")
}

fn prepare(image: &Image) -> Result<(usize, Targets), String> {
    let collection = locate_native_accessory_collection(image)?;
    let abi = arguments::abi(image).map_err(|error| error.describe("native accessory carrier"))?;
    let (view, table, baseline, box_builder, allocate) = if abi == Abi::Win64 {
        let children = locate_leyline_children(image)?;
        let (view, table, allocate) = locate_leyline_native_view(image, &children)?;
        let activities = better_activities::locate(image)?;
        let baseline = activities
            .first()
            .ok_or("native accessory box constructor missing")?
            .element;
        if activities.iter().any(|target| target.element != baseline) {
            return Err("native accessory box constructor not unique".to_owned());
        }
        // SAFETY: the child-list locator verified both native call sites and their arguments.
        let builder = unsafe {
            BoxBuilder::Unique(
                std::mem::transmute::<usize, UniqueBox>(children.make_unique),
                std::mem::transmute::<usize, AppendChild>(children.append),
            )
        };
        (view, table, baseline, builder, allocate)
    } else {
        let (baseline, push) = better_activities::locate_element_builders(image)?;
        let (view, table, allocate) = locate_typed_leyline_view(image, push)?;
        // SAFETY: the builder consumes the Box and child.
        let builder = BoxBuilder::Push(unsafe { std::mem::transmute::<usize, PushChild>(push) });
        (view, table, baseline, builder, allocate)
    };
    let raw_drop = raw_vector_drop(image, collection.dispatch, abi)?;
    // SAFETY: RawVec drops only the backing storage.
    let release = ReleaseBuffer(unsafe { std::mem::transmute::<usize, DropRawVector>(raw_drop) });
    if view.allocation_size != size_of::<RcView>() || view.callback_offset != 4 * size_of::<usize>() {
        return Err("native accessory carrier layout changed".to_owned());
    }
    let table = image
        .read(table, 10 * size_of::<usize>())
        .ok_or("native accessory carrier table unreadable")?;
    let mut native = [0usize; 10];
    for (slot, word) in native
        .iter_mut()
        .zip(table.as_chunks::<{ size_of::<usize>() }>().0.iter())
    {
        *slot = usize::from_le_bytes(*word);
    }
    let empty_weak = match abi {
        Abi::Win64 if observer_uses_entity_id(image, native[5]) => 0,
        Abi::SysV | Abi::Arm64 if unix_observer_accepts_empty_weak(image, native[5], abi) => usize::MAX,
        _ => return Err("native accessory observer requires an unsupported entity handle".to_owned()),
    };
    // SAFETY: all entries were verified against the native constructors and
    // compiler-emitted carrier vtable on this image before installing the hook.
    let targets = unsafe {
        let mut vtable = native;
        vtable[0] = drop_view as *const () as usize;
        vtable[6] = ignore_hosted_event as *const () as usize;
        #[cfg(target_arch = "aarch64")]
        let renderer = eq_accessory_render_entry as *const () as usize;
        #[cfg(not(target_arch = "aarch64"))]
        let renderer = eq_accessory_render as *const () as usize;
        vtable[view.render_slot] = renderer;
        Targets {
            allocate: std::mem::transmute::<usize, Allocate>(allocate),
            release,
            empty_box: std::mem::transmute::<usize, EmptyBox>(baseline),
            box_builder,
            render_empty: native[view.render_slot],
            vtable,
            child_tag: view.child_tag as usize,
            empty_weak,
            visible: collection.visible,
            body_message: collection.body_message,
        }
    };
    Ok((collection.dispatch, targets))
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    let (dispatch, targets) = prepare(image)?;
    TARGETS
        .set(targets)
        .map_err(|_| "native accessory collection already prepared".to_owned())?;
    // SAFETY: the dispatcher locator verifies its two-argument ABI.
    let hook = unsafe { Hook::install(dispatch, collect as *const () as usize, &COLLECT) }?;
    std::mem::forget(hook);
    Ok(())
}

#[cfg(test)]
#[test]
fn locates_the_owned_native_accessory_carrier() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        prepare(&image).unwrap_or_else(|error| panic!("{fixture}: {error}"));
    }
}
