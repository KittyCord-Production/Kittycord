use std::collections::BTreeMap;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

use super::{AnyElement, Div, USER_PANEL, box_deferred, locate};
use crate::utils::image::Image;

type Boxer = unsafe extern "C-unwind" fn(*mut AnyElement, *mut Div) -> *mut AnyElement;

struct HostBoxer {
    call: Boxer,
    vtable: usize,
}

static BOXER: OnceLock<HostBoxer> = OnceLock::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);

pub(super) fn is_foreground(data: &BTreeMap<String, String>) -> bool {
    available()
        && (data.contains_key("data-vc-collapsible-ui-user-area-detached")
            || wants_reveal(data)
            || super::super::surface_hooks::account_reveal().is_some())
}

pub(super) fn wants_reveal(data: &BTreeMap<String, String>) -> bool {
    data.contains_key("data-vc-collapsible-ui-account-reveal")
        || (data.contains_key("data-vc-collapsible-ui-user-area") && super::super::surface_refs::account_popup_pinned())
}

pub(in crate::components::gpui) fn available() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

pub(crate) fn install(image: &Image, render: usize) -> Result<(), String> {
    let [render_call] = image.call_refs(render)[..] else {
        return Err("native account host render call not unique".into());
    };
    let (start, _) = image
        .function_bounds(render_call)
        .ok_or("native account host parent unavailable")?;
    let code =
        super::super::surface_resolver::x64_function(image, start).ok_or("native account host parent unreadable")?;
    let index = code
        .iter()
        .position(|instruction| instruction.ip() as usize == render_call)
        .ok_or("native account host render call not in its parent")?;
    let stack_slot = |ins: &Instruction, register| {
        (ins.mnemonic() == Mnemonic::Lea
            && ins.op0_register() == register
            && matches!(ins.memory_base(), Register::RBP | Register::RSP)
            && ins.memory_index() == Register::None)
            .then(|| (ins.memory_base(), ins.memory_displacement64()))
    };
    let render_out = code[..index]
        .iter()
        .rev()
        .take(7)
        .find_map(|ins| stack_slot(ins, Register::RCX))
        .ok_or("native account host render output unavailable")?;
    let tail = &code[index + 1..];
    let box_index = tail
        .iter()
        .take(6)
        .position(|ins| ins.mnemonic() == Mnemonic::Call)
        .ok_or("native account host conversion missing")?;
    let destination = tail[..box_index]
        .iter()
        .any(|ins| stack_slot(ins, Register::RCX).is_some_and(|slot| slot != render_out));
    let consumes_output = tail[..box_index]
        .iter()
        .any(|ins| stack_slot(ins, Register::RDX) == Some(render_out));
    if !destination || !consumes_output {
        return Err("native account host conversion does not consume the render output".into());
    }
    let call = &tail[box_index];
    if call.op0_kind() != OpKind::NearBranch64 {
        return Err("native account host conversion is indirect".into());
    }
    let target = call.near_branch_target() as usize;
    let first = Decoder::with_ip(
        64,
        image.read(target, 15).ok_or("native account boxer unreadable")?,
        target as u64,
        DecoderOptions::NONE,
    )
    .decode();
    let candidate = if first.mnemonic() == Mnemonic::Jmp {
        locate::branch_target(image, &first).ok_or("native account boxer thunk unavailable")?
    } else {
        target
    };
    let vtable = div_vtable(image, candidate).ok_or("native account host Div boxer shape changed")?;
    crate::utils::arguments::forwards(image, candidate, 2)
        .map_err(|error| error.describe("native account host Div boxer"))?;
    // SAFETY: the caller uses the native Div boxer with distinct input and output slots.
    BOXER
        .set(HostBoxer {
            call: unsafe { std::mem::transmute::<usize, Boxer>(target) },
            vtable,
        })
        .map_err(|_| "account host already installed")?;
    super::super::surface_hooks::patch_account_box(
        image,
        call.ip() as usize,
        target,
        foreground_box as *const () as usize,
    )?;
    INSTALLED.store(true, Ordering::Release);
    Ok(())
}

fn div_vtable(image: &Image, entry: usize) -> Option<usize> {
    let code = super::super::surface_resolver::x64_function(image, entry)?;
    // The conversion copies a Div into its drawable and then writes the
    // drawable's vtable into the AnyElement output.
    let copies_div = code.windows(2).any(|ops| {
        ops[0].mnemonic() == Mnemonic::Mov
            && ops[0].op0_register() == Register::R8D
            && ops[0].op1_kind() == OpKind::Immediate32
            && ops[0].immediate32() as usize == size_of::<Div>()
            && ops[1].mnemonic() == Mnemonic::Call
    });
    if !copies_div {
        return None;
    }
    let word = |address| Some(usize::from_le_bytes(image.read(address, 8)?.try_into().ok()?));
    let mut tables = code.windows(2).filter_map(|ops| {
        let [load, store] = ops else { return None };
        if load.mnemonic() != Mnemonic::Lea
            || !load.is_ip_rel_memory_operand()
            || store.mnemonic() != Mnemonic::Mov
            || store.op0_kind() != OpKind::Memory
            || store.memory_displacement64() != 16
            || load.op0_register() != store.op1_register()
        {
            return None;
        }
        let table = load.ip_rel_memory_address() as usize;
        let size = word(table + 8)?;
        if size <= size_of::<Div>() || size > 0x400 || word(table + 16)? != 8 {
            return None;
        }
        let as_any = word(table + 24)?;
        let access = Decoder::with_ip(64, image.read(as_any, 15)?, as_any as u64, DecoderOptions::NONE).decode();
        // The drawable projects its typed Div from the tail of the allocation.
        (access.mnemonic() == Mnemonic::Lea
            && access.op0_register() == Register::RAX
            && access.memory_base() == Register::RCX
            && access.memory_index() == Register::None
            && access.memory_displacement64() as usize == size - size_of::<Div>())
        .then_some(table)
    });
    let table = tables.next()?;
    tables.next().is_none().then_some(table)
}

unsafe extern "C-unwind" fn foreground_box(out: *mut AnyElement, div: *mut Div) -> *mut AnyElement {
    let original = BOXER
        .get()
        .expect("native account boxer installed before the call patch");
    let priority = (is_foreground(&crate::plugin_api::surface_classes::data("userArea"))
        && unsafe { super::super::surface_hooks::is_account_host(div) })
    .then(|| super::surface_css::layer_priority("account-row"))
    .flatten();
    // SAFETY: the checked call owns both slots; the native boxer consumes the Div.
    let result = unsafe { (original.call)(out, div) };
    let Some(layer) = USER_PANEL.get() else { return result };
    if let Some(priority) = priority.filter(|_| unsafe { out.cast::<u64>().add(2).read() as usize } == original.vtable)
    {
        // SAFETY: the native boxer initialized the output. Take ownership while
        // leaving an empty slot for the native unwind path until the new box is ready.
        let child = unsafe { out.replace([0; 4]) };
        unsafe { out.write(box_deferred(layer.boxer, child, priority)) };
    }
    result
}
