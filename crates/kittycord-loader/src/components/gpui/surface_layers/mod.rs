use std::sync::OnceLock;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use super::{BASICS, Div, OVERLAY, box_deferred, locate, prepare_overlay, surface_css};
use crate::plugin_api::surface_classes;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::image::{Bounded, Image};

type AnyElement = [u64; 4];
const INLINE_COUNT: usize = 2;
const INLINE_BYTES: usize = INLINE_COUNT * size_of::<AnyElement>();

static USER_PANEL: OnceLock<Layer> = OnceLock::new();
#[cfg(all(windows, target_arch = "x86_64"))]
static CHILDREN: OnceLock<usize> = OnceLock::new();

#[cfg(all(windows, target_arch = "x86_64"))]
mod host_layer;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use host_layer::available as account_foreground_available;
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use host_layer::install as install_host_layer;
#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) fn account_foreground_available() -> bool {
    false
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
struct Layer {
    children: usize,
    boxer: usize,
}

/// Finds the builder that appends the boxed account row to the host Div and returns that Div.
pub(crate) fn user_panel_child(image: &Image, anchor: usize, end: usize) -> Result<usize, String> {
    let resolved = BASICS.get().is_none().then(|| locate::basics(image)).transpose()?;
    let basics = BASICS.get().or(resolved.as_ref()).ok_or("GPUI builders unavailable")?;
    let calls = locate::direct_calls(image, anchor, end - anchor, false)?;
    // Earlier calls can build other panel cards. The final Div-returning
    // append after the host ID is the one that adds the account row.
    let target = calls
        .iter()
        .rev()
        .copied()
        .find(|&target| {
            let Some((start, end)) = image.function_bounds(target).filter(|&(start, _)| start == target) else {
                return false;
            };
            let Ok(calls) = locate::direct_calls(image, start, (end - start).min(0x180), true) else {
                return false;
            };
            let [_, append, ..] = calls[..] else { return false };
            appends_element(image, append, basics) && returns_div(image, start, end)
        })
        .ok_or("user-panels-host account row builder unavailable")?;
    if target == basics.div_child || matches!(image.call_refs_within(target, 8), Bounded::Over) {
        return Err("account row builder is shared outside user-panels-host".into());
    }
    if calls.iter().filter(|&&call| call == target).count() != 1 {
        return Err("account row builder is reused within user-panels-host".into());
    }
    let abi_arguments = if image.arm64 { 2 } else { 3 };
    crate::utils::arguments::forwards(image, target, abi_arguments)
        .map_err(|err| err.describe("user-panels-host account row builder"))?;

    Ok(target)
}

pub(crate) fn prepare_user_panel(image: &Image) -> Result<(), String> {
    let resolved = BASICS.get().is_none().then(|| locate::basics(image)).transpose()?;
    let basics = BASICS.get().or(resolved.as_ref()).ok_or("GPUI builders unavailable")?;
    let layer = prepare(image, basics)?;
    USER_PANEL
        .set(layer)
        .map_err(|_| "account panel stacking already prepared".into())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn prepare_children(image: &Image) -> Result<(), String> {
    let resolved = BASICS.get().is_none().then(|| locate::basics(image)).transpose()?;
    let basics = BASICS.get().or(resolved.as_ref()).ok_or("GPUI builders unavailable")?;
    CHILDREN
        .set(children_field(image, basics)?)
        .map_err(|_| "GPUI Div children already prepared".into())
}

fn children_field(image: &Image, basics: &locate::Basics) -> Result<usize, String> {
    if basics.children + INLINE_BYTES + size_of::<usize>() > size_of::<Div>() || !verified_children(image, basics.push)
    {
        return Err("GPUI Div children storage changed".into());
    }
    Ok(basics.children)
}

fn prepare(image: &Image, basics: &locate::Basics) -> Result<Layer, String> {
    let children = children_field(image, basics)?;
    let (boxer, _) = OVERLAY
        .get()
        .copied()
        .map_or_else(|| prepare_overlay(image, basics.style_mut), Ok)?;
    Ok(Layer { children, boxer })
}

fn appends_element(image: &Image, mut entry: usize, basics: &locate::Basics) -> bool {
    // The typed host thunk adds the children field before tail-calling the GPUI vector push.
    let mut adjusted = false;
    for _ in 0..5 {
        if entry == basics.push {
            return adjusted;
        }
        if image.arm64 {
            let Ok(code) = locate::decode_arm64(image, entry, 8) else {
                return false;
            };
            match code.as_slice() {
                [(_, Ins::B(next)), ..] => entry = *next,
                [
                    (
                        _,
                        Ins::Add {
                            rd: 0,
                            rn: 0,
                            imm,
                            flags: false,
                        },
                    ),
                    (_, Ins::B(next)),
                ] if !adjusted && *imm == basics.children as i64 => {
                    adjusted = true;
                    entry = *next;
                }
                _ => return false,
            }
        } else {
            let Some(bytes) = image.read(entry, 24) else {
                return false;
            };
            let mut code = Decoder::with_ip(64, bytes, entry as u64, DecoderOptions::NONE);
            let mut branch = code.decode();
            let host = locate::abi(image).0[0];
            if !adjusted
                && branch.mnemonic() == Mnemonic::Add
                && branch.op0_register() == host
                && immediate(&branch) == Some(basics.children as u64)
            {
                adjusted = true;
                branch = code.decode();
            }
            if branch.mnemonic() != Mnemonic::Jmp {
                return false;
            }
            let Some(next) = locate::branch_target(image, &branch) else {
                return false;
            };
            entry = next;
        }
    }
    false
}

fn immediate(ins: &iced_x86::Instruction) -> Option<u64> {
    matches!(
        ins.op1_kind(),
        OpKind::Immediate8
            | OpKind::Immediate8to32
            | OpKind::Immediate8to64
            | OpKind::Immediate32
            | OpKind::Immediate32to64
    )
    .then(|| ins.immediate(1))
}

fn returns_div(image: &Image, start: usize, end: usize) -> bool {
    if image.arm64 {
        let Ok(code) = locate::decode_arm64(image, start, end - start) else {
            return false;
        };
        let Some(out) = code.iter().take(16).find_map(|&(_, ins)| match ins {
            Ins::MovReg { rd, rm: 8 } => Some(rd),
            _ => None,
        }) else {
            return false;
        };
        let normal = code.iter().take_while(|(_, ins)| !matches!(ins, Ins::Ret));
        let tail = (size_of::<Div>() - size_of::<usize>()) as i64;
        normal.clone().any(|&(_, ins)| {
            matches!(ins,
                Ins::Store { rn, offset, size: 8, mode: Addressing::Offset, simd: false, .. }
                    if rn == out && offset == tail
            )
        }) && normal
            .filter(|&&(_, ins)| {
                matches!(ins,
                    Ins::StorePair { rn, size: 16, mode: Addressing::Offset, simd: true, .. } if rn == out
                )
            })
            .count()
            == (size_of::<Div>() - size_of::<usize>()) / 32
    } else {
        let Some(code) = super::surface_resolver::x64_function(image, start) else {
            return false;
        };
        let count = locate::abi(image).1[2];
        code.windows(7).any(|ops| {
            let set = &ops[0];
            set.mnemonic() == Mnemonic::Mov
                && set.op0_register() == count
                && immediate(set) == Some(size_of::<Div>() as u64)
                && ops[1..].iter().any(|ins| ins.mnemonic() == Mnemonic::Call)
                && ops[1..].iter().all(|ins| ins.mnemonic() != Mnemonic::Ret)
        })
    }
}

fn verified_children(image: &Image, push: usize) -> bool {
    // SmallVec stores the inline length or heap capacity after the two inline slots.
    // Native push selects the heap base and count only when that value exceeds the inline capacity.
    if image.arm64 {
        let Ok(code) = locate::decode_arm64(image, push, 0x120) else {
            return false;
        };
        code.windows(7).any(|ops| {
            matches!(ops,
                [(_, Ins::Load { rt: length, rn: owner, offset, size: 8, mode: Addressing::Offset, simd: false }),
                 (_, Ins::Load { rt: heap, rn: from, offset: 0, size: 8, mode: Addressing::Offset, simd: false }),
                 (_, Ins::Add { rd: 31, rn: count, imm, flags: true }),
                 (_, Ins::Csel { rn, rm, cond: 8, .. }),
                 (_, Ins::Mov { rd: inline_reg, imm: inline_offset }),
                 (_, Ins::Mov { rd: heap_reg, imm: heap_offset }),
                 (_, Ins::Csel { rn: spilled, rm: inline, cond: 8, .. })]
                    if *offset == INLINE_BYTES as i64 && owner == from && count == length
                        && *imm == -(INLINE_COUNT as i64) && rn == heap && rm == owner
                        && *inline_offset == INLINE_BYTES as u64 && *heap_offset == size_of::<usize>() as u64
                        && spilled == heap_reg && inline == inline_reg
            )
        })
    } else {
        let Some(code) = super::surface_resolver::x64_function(image, push) else {
            return false;
        };
        code.windows(4).enumerate().any(|(index, ops)| {
            let [length, compare, heap, choose] = ops else {
                return false;
            };
            let owner = length.memory_base();
            length.mnemonic() == Mnemonic::Mov
                && length.op1_kind() == OpKind::Memory
                && length.memory_displacement64() == INLINE_BYTES as u64
                && compare.mnemonic() == Mnemonic::Cmp
                && compare.op0_register() == length.op0_register()
                && immediate(compare) == Some((INLINE_COUNT + 1) as u64)
                && heap.mnemonic() == Mnemonic::Mov
                && heap.op1_kind() == OpKind::Memory
                && heap.memory_base() == owner
                && heap.memory_displacement64() == 0
                && choose.mnemonic() == Mnemonic::Cmovb
                && choose.op0_register() == heap.op0_register()
                && choose.op1_register() == owner
                && code[..index].iter().rev().take(6).any(|select_length| {
                    select_length.mnemonic() == Mnemonic::Lea
                        && select_length.memory_base() == owner
                        && select_length.memory_index() == Register::None
                        && select_length.memory_displacement64() == size_of::<usize>() as u64
                        && code[index + 4..].iter().take(5).any(|choose_length| {
                            choose_length.mnemonic() == Mnemonic::Cmovae
                                && choose_length.op1_register() == select_length.op0_register()
                        })
                })
        })
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(crate) struct PendingPanel<'a> {
    layer: &'a Layer,
    count: usize,
    priority: usize,
}

/// Records the host length before GPUI attempts to append the native account row.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(crate) unsafe fn pending_user_panel(host: *const Div) -> Option<PendingPanel<'static>> {
    let layer = USER_PANEL.get()?;
    let id = surface_classes::native_id("userArea")?;
    let data = surface_classes::data("userArea");
    #[cfg(all(windows, target_arch = "x86_64"))]
    if host_layer::available() {
        super::surface_hooks::sample_account_reveal(
            data.contains_key("data-vc-collapsible-ui-user-area"),
            host_layer::wants_reveal(&data),
        );
        if host_layer::is_foreground(&data) {
            return None;
        }
    }
    let priority = surface_css::layer_priority(id)?;
    let priority = if data.contains_key("data-vc-collapsible-ui-user-area-detached") {
        // Use the same foreground priority as GPUI's other floating controls.
        usize::MAX
    } else {
        priority
    };
    // SAFETY: the verified native account builder supplies its initialized host.
    let children = unsafe { layer.children(host.cast_mut()) }?;
    Some(PendingPanel {
        layer,
        count: children.count,
        priority,
    })
}

impl PendingPanel<'_> {
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    pub(crate) unsafe fn defer(self, output: *mut Div) {
        // SAFETY: the original builder initialized the output using the checked GPUI layout.
        let Some(children) = (unsafe { self.layer.children(output) }) else {
            return;
        };
        // An empty boxed child can leave GPUI's vector unchanged.
        if children.count.checked_sub(self.count) != Some(1) {
            return;
        }
        // SAFETY: the original appended this one live child. Remove it from
        // the owning vector before passing it to the allocating native boxer.
        unsafe {
            let index = children.count - 1;
            let slot = children.elements.add(index);
            let child = slot.read();
            children.length.write(index);
            slot.write(box_deferred(self.layer.boxer, child, self.priority));
            children.length.write(children.count);
        }
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
struct Children {
    elements: *mut AnyElement,
    length: *mut usize,
    count: usize,
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn children_ready() -> bool {
    CHILDREN.get().is_some()
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) unsafe fn take_children(div: *mut Div) -> Vec<AnyElement> {
    // SAFETY: the caller owns this live Div and CHILDREN holds its verified field.
    let Some(children) = CHILDREN.get().and_then(|&field| unsafe { children(div, field) }) else {
        return Vec::new();
    };
    // SAFETY: the count covers initialized elements, which move out as the length drops to zero.
    unsafe {
        let taken = std::slice::from_raw_parts(children.elements, children.count).to_vec();
        children.length.write(0);
        taken
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) unsafe fn last_child_first(div: *mut Div) {
    // SAFETY: the caller owns this live Div and CHILDREN holds its verified field.
    if let Some(children) = CHILDREN.get().and_then(|&field| unsafe { children(div, field) }) {
        // SAFETY: the count covers initialized elements of the vector this call has to itself.
        unsafe { std::slice::from_raw_parts_mut(children.elements, children.count) }.rotate_right(1);
    }
}

impl Layer {
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    unsafe fn children(&self, div: *mut Div) -> Option<Children> {
        // SAFETY: prepare verified the Div field and native push's SmallVec layout.
        unsafe { children(div, self.children) }
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
unsafe fn children(div: *mut Div, field: usize) -> Option<Children> {
    if div.is_null() {
        return None;
    }
    // SAFETY: children_field verified the Div field and native push's SmallVec layout.
    let storage = unsafe { div.cast::<u8>().add(field) };
    let header = unsafe { storage.add(INLINE_BYTES).cast::<usize>() };
    let capacity = unsafe { header.read() };
    let (elements, length) = if capacity <= INLINE_COUNT {
        (storage.cast::<AnyElement>(), header)
    } else {
        (unsafe { storage.cast::<*mut AnyElement>().read() }, unsafe {
            storage.add(size_of::<usize>()).cast::<usize>()
        })
    };
    let count = unsafe { length.read() };
    if elements.is_null()
        || !elements.is_aligned()
        || (capacity > INLINE_COUNT && count > capacity)
        || count > isize::MAX as usize / size_of::<AnyElement>()
    {
        return None;
    }
    Some(Children {
        elements,
        length,
        count,
    })
}
#[test]
fn surface_layers_locate_the_native_child_storage_and_boxer() {
    for fixture in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let basics = locate::basics(&image).unwrap();
        let layer = prepare(&image, &basics).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(layer.children, basics.children);
    }
}

#[test]
fn surface_layers_move_only_the_new_account_child() {
    #[repr(C)]
    struct Payload {
        child: AnyElement,
        priority: usize,
    }

    fn tagged(payload: &Payload) -> AnyElement {
        let mut child = payload.child;
        child[3] = payload.priority as u64;
        child
    }

    #[cfg(target_arch = "x86_64")]
    unsafe extern "C-unwind" fn test_box(output: *mut AnyElement, input: *const Payload) {
        // SAFETY: the fixture calls the same ABI as the native boxer with live input/output slots.
        unsafe { output.write(tagged(&*input)) };
    }

    #[cfg(target_arch = "aarch64")]
    #[allow(improper_ctypes_definitions)]
    unsafe extern "C-unwind" fn test_box(input: *const Payload) -> AnyElement {
        // SAFETY: the fixture calls the same ABI as the native boxer with a live input slot.
        tagged(unsafe { &*input })
    }

    let layer = Layer {
        children: 0,
        boxer: test_box as *const () as usize,
    };
    let mut host = Div([0; size_of::<Div>()]);
    let sibling = [10, 11, 12, 13];
    let account = [20, 21, 22, 23];
    let expected = [20, 21, 22, 7];
    let pending = |count| PendingPanel {
        layer: &layer,
        count,
        priority: 7,
    };

    let host = std::ptr::addr_of_mut!(host);
    let data = host.cast::<u8>();
    let capacity = unsafe { data.add(INLINE_BYTES).cast::<usize>() };
    let inline = data.cast::<AnyElement>();
    // SAFETY: the simulated Div has space and alignment for the verified inline layout.
    unsafe {
        inline.write(sibling);
        inline.add(1).write(account);
        capacity.write(2);
        pending(2).defer(host);
        assert_eq!(inline.add(1).read(), account);
        pending(1).defer(host);
        assert_eq!(inline.read(), sibling);
        assert_eq!(inline.add(1).read(), expected);
        assert_eq!(capacity.read(), 2);
    }

    let mut heap = [sibling, sibling, account];
    // SAFETY: the simulated spilled layout points at the live backing array.
    unsafe {
        data.cast::<*mut AnyElement>().write(heap.as_mut_ptr());
        data.add(size_of::<usize>()).cast::<usize>().write(heap.len());
        capacity.write(heap.len());
        pending(2).defer(host);
    }
    assert_eq!(heap, [sibling, sibling, expected]);
}
