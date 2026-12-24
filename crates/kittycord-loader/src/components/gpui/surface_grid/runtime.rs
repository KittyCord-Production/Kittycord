use std::cell::RefCell;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use super::{GridConversion, Scale, storage, template::Template};
use crate::utils::{hook::Hook, image::Image};

type Templates = [Option<Arc<Template>>; 2];

static NODE_FIELDS: OnceLock<std::collections::BTreeMap<&'static str, usize>> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ALLOCATOR: OnceLock<storage::HostAllocator> = OnceLock::new();
static NATIVE: OnceLock<Native> = OnceLock::new();

#[derive(Clone, Copy)]
struct Native {
    style: [usize; 2],
    input: [usize; 2],
    scale: Scale,
}

struct Layout {
    identity: usize,
    binding: Option<Binding>,
}

struct Binding {
    marker: u16,
    original: [GridOption; 2],
    templates: Templates,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
struct GridOption {
    repeat: u16,
    min_size: u8,
}

impl GridOption {
    unsafe fn read(style: *const u8, offset: usize) -> Self {
        // SAFETY: the caller owns or borrows the verified native Style.
        unsafe {
            let min_size = style.add(offset + 2).read();
            // An empty native option leaves its count uninitialized.
            let repeat = if min_size == u8::MAX {
                0
            } else {
                style.add(offset).cast::<u16>().read_unaligned()
            };
            Self { repeat, min_size }
        }
    }

    unsafe fn write(self, style: *mut u8, offset: usize) {
        // SAFETY: the caller owns the verified native Style's template field.
        unsafe {
            style.add(offset).cast::<u16>().write_unaligned(self.repeat);
            style.add(offset + 2).write(self.min_size);
        }
    }
}

thread_local! {
    static LAYOUT: RefCell<Option<Layout>> = const { RefCell::new(None) };
}

pub(in crate::components::gpui) struct LayoutScope(Option<Layout>);

impl Drop for LayoutScope {
    fn drop(&mut self) {
        LAYOUT.replace(self.0.take());
    }
}

pub(in crate::components::gpui) fn enter_layout(identity: usize) -> Option<LayoutScope> {
    if !crate::plugin_api::surface_classes::active() || ORIGINAL.load(Ordering::Acquire) == 0 {
        return None;
    }
    Some(enter(identity))
}

fn enter(identity: usize) -> LayoutScope {
    LayoutScope(LAYOUT.replace(Some(Layout {
        identity,
        binding: None,
    })))
}

/// Adds a per-layout identifier to the initialized GPUI Style. Native layout
/// copies this Style by value before calling the conversion.
pub(in crate::components::gpui) unsafe fn remember(identity: usize, style: *mut u8, templates: Templates) {
    let Some(&Native { style: offsets, .. }) = NATIVE.get() else {
        return;
    };
    LAYOUT.with_borrow_mut(|active| {
        let Some(layout) = active.as_mut().filter(|layout| layout.identity == identity) else {
            return;
        };
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let marker = 0x8000 | (NEXT.fetch_add(1, Ordering::Relaxed) & 0x7fff);
        // Use two valid option values with complementary counts. Both must
        // agree with this layout before the converter uses the binding.
        let current = offsets.map(|offset| unsafe { GridOption::read(style, offset) });
        let original = layout
            .binding
            .as_ref()
            .filter(|previous| current == [marker_option(previous.marker, 0), marker_option(previous.marker, 1)])
            .map_or(current, |previous| previous.original);
        unsafe { mark(style, marker, offsets) };
        layout.binding = Some(Binding {
            marker,
            original,
            templates,
        });
    });
}

fn marker_option(marker: u16, axis: usize) -> GridOption {
    GridOption {
        repeat: if axis == 0 { marker } else { !marker },
        min_size: 0,
    }
}

unsafe fn mark(style: *mut u8, marker: u16, offsets: [usize; 2]) {
    for (axis, offset) in offsets.into_iter().enumerate() {
        unsafe { marker_option(marker, axis).write(style, offset) };
    }
}

struct Marked {
    input: *mut u8,
    marker: u16,
    offsets: [usize; 2],
}

impl Drop for Marked {
    fn drop(&mut self) {
        // SAFETY: restore took these fields from the input the hooked call still borrows.
        unsafe { mark(self.input, self.marker, self.offsets) };
    }
}

// The converter sees the original options in place. Dropping Marked puts the
// marker back, also on unwind, before the host reads the input again.
unsafe fn restore(input: *mut u8) -> Option<(Templates, Marked)> {
    let &Native { input: offsets, .. } = NATIVE.get()?;
    if input.is_null() {
        return None;
    }
    LAYOUT.with_borrow(|active| {
        let binding = active.as_ref()?.binding.as_ref()?;
        if !offsets
            .into_iter()
            .enumerate()
            .all(|(axis, offset)| (unsafe { GridOption::read(input, offset) }) == marker_option(binding.marker, axis))
        {
            return None;
        }
        for (offset, original) in offsets.into_iter().zip(binding.original) {
            unsafe { original.write(input, offset) };
        }
        Some((
            binding.templates.clone(),
            Marked {
                input,
                marker: binding.marker,
                offsets,
            },
        ))
    })
}

pub(in crate::components::gpui) fn install(
    image: &Image,
    fields: &super::super::surface_style_layout::ComputedFields,
) -> Result<(), String> {
    let conversion = GridConversion::locate(image)?;
    let mut offsets = std::collections::BTreeMap::new();
    use super::super::surface_style as style;
    for name in style::SIZES
        .iter()
        .chain(&style::INSET)
        .chain(&style::PADDING)
        .chain(&style::MARGIN)
        .chain(&style::GAPS)
        .chain(&style::BORDERS)
    {
        let Some(source) = style::field(name, fields) else {
            continue;
        };
        let Some(&offset) = conversion.copied.get(&source) else {
            continue;
        };
        if (1..8).all(|i| conversion.copied.get(&(source + i)) == Some(&(offset + i))) {
            offsets.insert(*name, offset);
        }
    }
    for name in ["position", "display"] {
        if let Some(source) = style::field(name, fields)
            && let Some(&offset) = conversion.copied.get(&source)
        {
            offsets.insert(name, offset);
        }
    }
    let _ = NODE_FIELDS.set(offsets);
    // SAFETY: the constructor allocates and frees these exact vector layouts.
    let allocator = unsafe {
        storage::HostAllocator {
            allocate: std::mem::transmute::<usize, unsafe extern "C-unwind" fn(usize, usize) -> *mut u8>(
                conversion.allocate,
            ),
            deallocate: std::mem::transmute::<usize, unsafe extern "C-unwind" fn(*mut u8, usize, usize)>(
                conversion.deallocate,
            ),
        }
    };
    ALLOCATOR
        .set(allocator)
        .map_err(|_| "GPUI grid allocator already initialized")?;
    NATIVE
        .set(Native {
            style: conversion.marks,
            input: conversion.templates,
            scale: conversion.scale,
        })
        .map_err(|_| "GPUI grid templates already initialized")?;
    #[cfg(target_arch = "x86_64")]
    let entry = convert as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let entry = match conversion.scale {
        Scale::Arguments => eq_grid_convert_entry as *const () as usize,
        Scale::Field(_) => convert_copy as *const () as usize,
    };
    // SAFETY: the locator found the host's GPUI-to-Taffy conversion.
    let hook = unsafe { Hook::install(conversion.style, entry, &ORIGINAL)? };
    std::mem::forget(hook);
    Ok(())
}

#[derive(Default)]
struct NodeFields(Vec<(*mut LengthBytes, LengthBytes)>, Vec<(*mut u8, u8)>);

type LengthBytes = [std::mem::MaybeUninit<u8>; 8];

impl Drop for NodeFields {
    fn drop(&mut self) {
        // SAFETY: the converter still borrows the caller's temporary layout input.
        for (slot, value) in self.1.drain(..).rev() {
            unsafe { slot.write(value) };
        }
        for (slot, value) in self.0.drain(..).rev() {
            unsafe { slot.write_unaligned(value) };
        }
    }
}

unsafe fn convert_with<R>(out: *mut u8, input: *const u8, arguments: [f32; 2], original: impl FnOnce() -> R) -> R {
    let restored = unsafe { restore(input.cast_mut()) };
    let [rem_size, scale] = match NATIVE.get().map(|native| native.scale) {
        Some(Scale::Field(offset)) if restored.is_some() => {
            // SAFETY: the locator found both f32 fields in the converter's input.
            unsafe { input.add(offset).cast::<[f32; 2]>().read_unaligned() }
        }
        _ => arguments,
    };
    let mut saved = NodeFields::default();
    if restored.is_none()
        && super::super::surface_css::has_nodes()
        && let Some(offsets) = NODE_FIELDS.get()
        && let Some(identity) = LAYOUT.with_borrow(|scope| scope.as_ref().map(|layout| layout.identity))
        && let Some(styles) = super::super::surface_css::child_style(identity, super::super::surface_css::Part::Node)
    {
        for (name, value) in styles {
            let Some(&offset) = offsets.get(name.as_str()) else {
                continue;
            };
            if matches!(name.as_str(), "position" | "display") {
                if let super::super::surface_style::Value::Enum(byte) = value
                    && (name == "position" || byte == 3)
                {
                    // SAFETY: the mapped enum byte belongs to the same temporary input as the lengths.
                    unsafe {
                        let slot = input.cast_mut().add(offset);
                        saved.1.push((slot, slot.read()));
                        slot.write(byte);
                    }
                }
                continue;
            }
            let super::super::surface_style::Value::Scalar(tag, length) = value else {
                continue;
            };
            // SAFETY: all eight bytes were traced from this length to the temporary converter input.
            unsafe {
                let slot = input.cast_mut().add(offset).cast::<LengthBytes>();
                saved.0.push((slot, slot.read_unaligned()));
                slot.cast::<[u32; 2]>().write_unaligned([tag, length.to_bits()]);
            }
        }
    }
    let result = original();
    drop(saved);
    let Some((templates, marked)) = restored else {
        return result;
    };
    drop(marked);
    let Some(allocator) = ALLOCATOR.get() else {
        return result;
    };
    let _ = std::panic::catch_unwind(|| {
        const VECTOR_SIZE: usize = 3 * size_of::<usize>();
        // The verified Taffy Style starts with the row and column template vectors.
        for (axis, template) in templates.iter().enumerate() {
            if let Some(template) = template {
                // SAFETY: the native conversion just initialized these fields and
                // retains ownership until it returns to the Taffy request.
                unsafe { storage::replace(out.add(axis * VECTOR_SIZE), allocator, template, rem_size, scale) };
            }
        }
    });
    result
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C-unwind" fn convert(out: *mut u8, input: *const u8, rem_size: f32, scale: f32) -> *mut u8 {
    type Convert = unsafe extern "C-unwind" fn(*mut u8, *const u8, f32, f32) -> *mut u8;
    // SAFETY: the platform's C ABI places the output and input in the registers
    // used by the verified converter. A converter that reads its scale from the
    // input ignores the float registers, which pass through unchanged.
    let original: Convert = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    unsafe { convert_with(out, input, [rem_size, scale], || original(out, input, rem_size, scale)) }
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_grid_convert_entry",
    "_eq_grid_convert_entry:",
    "mov x1, x8",
    "b {convert}",
    ".globl _eq_grid_convert_original",
    "_eq_grid_convert_original:",
    "mov x8, x1",
    "br x2",
    convert = sym convert,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_grid_convert_entry();
    fn eq_grid_convert_original(
        style: *const u8,
        out: *mut u8,
        address: usize,
        rem_size: f32,
        scale: f32,
    ) -> crate::utils::arm64::Pair;
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" fn convert(
    style: *const u8,
    out: *mut u8,
    rem_size: f32,
    scale: f32,
) -> crate::utils::arm64::Pair {
    // SAFETY: the tail-call shim restores the native indirect-result register.
    unsafe {
        convert_with(out, style, [rem_size, scale], || {
            eq_grid_convert_original(style, out, ORIGINAL.load(Ordering::Acquire), rem_size, scale)
        })
    }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" fn convert_copy(
    out: *mut u8,
    input: *const u8,
    rem_size: f32,
    scale: f32,
) -> crate::utils::arm64::Pair {
    type Convert = unsafe extern "C-unwind" fn(*mut u8, *const u8, f32, f32) -> crate::utils::arm64::Pair;
    // SAFETY: the verified converter takes its output in x0 and input in x1 and
    // ignores the float registers, which pass through unchanged.
    let original: Convert = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    unsafe { convert_with(out, input, [rem_size, scale], || original(out, input, rem_size, scale)) }
}

#[test]
fn surface_grid_tracks_copied_styles_and_ignores_unrelated_layouts() {
    let native = *NATIVE.get_or_init(|| Native {
        style: [0x25c, 0x258],
        input: [0xe8, 0xec],
        scale: Scale::Field(0xf0),
    });
    let mut style = [0u8; 0x278];
    let copy = |style: &[u8; 0x278]| {
        let mut input = [0u8; 0x10c];
        for (from, to) in native.style.into_iter().zip(native.input) {
            input[to..to + 3].copy_from_slice(&style[from..from + 3]);
        }
        input
    };
    let parent = Arc::new(Template::parse("[parent] 10px 1fr").unwrap());
    let child = Arc::new(Template::parse("[child] 20px 1fr").unwrap());
    let outer = enter(1);
    let get = |input: &mut [u8; 0x10c]| {
        let before = *input;
        let (templates, marked) = unsafe { restore(input.as_mut_ptr()) }?;
        assert_eq!(*input, [0u8; 0x10c]);
        drop(marked);
        assert_eq!(*input, before);
        Some(templates)
    };
    unsafe { remember(1, style.as_mut_ptr(), [None, Some(parent.clone())]) };
    unsafe { remember(2, style.as_mut_ptr(), [None, Some(child.clone())]) };
    let mut copied = copy(&style);
    assert_eq!(get(&mut copied), Some([None, Some(parent.clone())]));
    assert!(get(&mut [0u8; 0x10c]).is_none());
    {
        let _inner = enter(2);
        let mut own = [0u8; 0x278];
        unsafe { remember(2, own.as_mut_ptr(), [Some(child.clone()), None]) };
        assert!(get(&mut copied).is_none());
        assert_eq!(get(&mut copy(&own)), Some([Some(child), None]));
    }
    assert_eq!(get(&mut copied), Some([None, Some(parent)]));
    drop(outer);
    assert!(get(&mut copied).is_none());
}
