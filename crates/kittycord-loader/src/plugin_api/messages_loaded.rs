use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use crate::plugin_api::extensions;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

static FOUND: OnceLock<Landed> = OnceLock::new();
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landed {
    handler: usize,
    pages: u8,
    stride: usize,
}

fn referencing(image: &Image, text: &[u8]) -> Vec<usize> {
    let mut functions: Vec<usize> = image
        .find(text)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    functions.sort_unstable();
    functions.dedup();
    functions
}

// The history op logs "history: page landed" while it applies a batch of fetched pages, and its only caller takes
// that batch as a Vec of pages, each starting with its channel id. The caller logs the stale page retry too, and
// first sizes its loop over the pages as the Vec's length times the page size.
pub fn locate(image: &Image) -> Result<Landed, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("messages loaded"))?;
    let [applies] = referencing(image, b"history: page landed")[..] else {
        return Err("no single function logs a landed history page".to_owned());
    };
    let mut handlers: Vec<usize> = image
        .callers(applies)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    handlers.sort_unstable();
    handlers.dedup();
    let [handler] = handlers[..] else {
        return Err(format!(
            "{} callers apply landed history pages, expected 1",
            handlers.len()
        ));
    };
    if !referencing(image, b"history: a stale page landed; asked again").contains(&handler) {
        return Err("the landed page handler does not retry stale pages".to_owned());
    }
    let (start, end) = image
        .function_bounds(handler)
        .ok_or("the landed page handler has no bounds")?;
    let (pages, stride) = flow::walk(image, start, end, |insn, state| match insn.op {
        Op::Multiply { src, by, .. }
            if let Value::Loaded {
                from: Holder::Argument(pages),
                offset: 16,
                size: 8,
            } = state.operand(src)
                && let Value::Constant(stride) = state.operand(by) =>
        {
            ControlFlow::Break((pages, stride as usize))
        }
        _ => ControlFlow::Continue(()),
    })
    .ok_or("the landed page handler does not size its pages")?;
    if !image.arm64 {
        arguments::forwards(image, handler, 6).map_err(|refusal| refusal.describe("landed page handler"))?;
    }
    if usize::from(pages) >= flow::argument_registers(abi).len().min(6) {
        return Err(format!("the landed page handler takes its pages as argument {pages}"));
    }
    Ok(Landed { handler, pages, stride })
}

extern "C" fn seen(pages: *const [usize; 3]) {
    let Some(found) = FOUND.get() else { return };
    // SAFETY: `pages` is the handler's Vec of pages, laid out as capacity, pointer and length, and every page starts
    // with its channel id.
    let channels: Vec<u64> = unsafe {
        let [_, ptr, len] = pages.read();
        if ptr == 0 || len > 1000 {
            return;
        }
        (0..len)
            .map(|page| ((ptr + page * found.stride) as *const u64).read())
            .filter(|&channel| extensions::is_snowflake(channel))
            .collect()
    };
    for channel in channels {
        crate::bridge::dispatch_event("equicord:messages-loaded", json!({ "channelId": channel.to_string() }));
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn detour(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> usize {
    let pages = FOUND.get().map_or(0, |found| usize::from(found.pages));
    seen([a, b, c, d, e, f][pages] as *const [usize; 3]);
    // SAFETY: set before the entry is patched, and the locator checked that the handler reads at most six arguments.
    let original: extern "C-unwind" fn(usize, usize, usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(a, b, c, d, e, f)
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_messages_loaded_entry();
}

#[cfg(target_arch = "aarch64")]
extern "C" fn seen_argument(arguments: *const [usize; 8]) {
    let Some(found) = FOUND.get() else { return };
    // SAFETY: the entry spilled x0..x7 there.
    seen(unsafe { arguments.read() }[usize::from(found.pages)] as *const [usize; 3]);
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl {entry}",
    ".p2align 2",
    "{entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    add x0, sp, #16",
    "    bl {seen}",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x6, x7, [sp, #64]",
    "    ldr x8, [sp, #80]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    br x16",
    seen = sym seen_argument,
    entry = sym eq_messages_loaded_entry,
    tramp = sym TRAMPOLINE,
);

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("messages_loaded: {error}"),
    };
    let _ = FOUND.set(found);
    #[cfg(target_arch = "aarch64")]
    let detour = eq_messages_loaded_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = detour as *const () as usize;
    // SAFETY: the target is the landed page handler, and the detour forwards every argument it reads.
    if let Err(error) = unsafe { Hook::install(found.handler, detour, &TRAMPOLINE) } {
        return format!("messages_loaded: hook failed: {error}");
    }
    format!(
        "messages_loaded: hooked the landed page handler at {:#x}",
        found.handler - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_messages_loaded() {
        use crate::utils::pins::{Address, Index, Pins, Size};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "messages_loaded");
            pins.pin("handler", Some(Address(found.handler - image.base)));
            pins.pin("pages_argument", Some(Index(usize::from(found.pages))));
            pins.pin("page_size", Some(Size(found.stride)));
        }
    }
}
