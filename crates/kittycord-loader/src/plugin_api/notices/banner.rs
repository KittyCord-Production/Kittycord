//! Native notice bar for `crate::plugin_api::notices`.
//!
//! Hooks the wrapper around Phoenix's frame notices. While a plugin has a notice queued it takes
//! the place of Phoenix's own notices, which stay mounted but hidden.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicUsize;
#[cfg(target_arch = "x86_64")]
use std::sync::atomic::Ordering;

use crate::components::gpui::{self, Div, Gpui};
#[cfg(target_arch = "x86_64")]
use crate::utils::arguments;
use crate::utils::image::Image;

static BANNER_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
const ARGUMENTS: usize = 3;
#[cfg(all(not(windows), target_arch = "x86_64"))]
const ARGUMENTS: usize = 5;

#[repr(C)]
struct FrameNotices {
    cap: usize,
    ptr: *mut [u64; 4],
    len: usize,
    shown: u8,
}

fn locate_frame_notices(image: &Image) -> Result<usize, String> {
    let [banner_status, notice_tick] = [
        &b"alloc::rcs::rc::Rc<discord_desktop_shared::scope::Followed<libdiscord_ops_surfaces::global_banner_preview::GlobalBannerPreviewStatus>>"[..],
        b"discord_desktop_workspace::regions::NoticeTick",
    ]
    .map(|needle| {
        image
            .find(needle)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_start(site))
            .collect::<BTreeSet<_>>()
    });
    let renders: Vec<usize> = banner_status.intersection(&notice_tick).copied().collect();
    let [render] = renders[..] else {
        return Err(format!("frame notices renderer not unique ({} matches)", renders.len()));
    };
    // On Win64 the renderer fills the notice tuple in its caller's stack frame.
    // The caller's own result is a workspace frame, with a different layout.
    #[cfg(all(windows, target_arch = "x86_64"))]
    return Ok(render);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let mut wrappers: Vec<usize> = image
            .callers(render)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        wrappers.sort_unstable();
        wrappers.dedup();
        match wrappers[..] {
            [wrapper] => Ok(wrapper),
            _ => Err(format!("frame notices wrapper not unique ({} matches)", wrappers.len())),
        }
    }
}

fn entry(image: &Image) -> Result<usize, String> {
    let target = locate_frame_notices(image)?;
    #[cfg(target_arch = "x86_64")]
    if !image.arm64 {
        arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("the frame notices hook"))?;
    }
    Ok(target)
}

const NOTICE_ACTION_ID: &str = "equicord-notice-action";
const NOTICE_DISMISS_ID: &str = "equicord-notice-dismiss";

fn on_notice_action(id: &str) {
    crate::plugin_api::notices::trigger_action(id);
}

fn on_notice_dismiss(id: &str) {
    crate::plugin_api::notices::dismiss(id);
}

fn banner_bg(color: &str) -> [f32; 4] {
    match color {
        "DANGER" => [0.997, 0.71, 0.45, 1.0],
        "WARNING" => [0.105, 0.78, 0.40, 1.0],
        "INFO" => [0.556, 0.90, 0.40, 1.0],
        "STREAMER_MODE" => [0.728, 0.47, 0.40, 1.0],
        "SPOTIFY" => [0.392, 0.73, 0.42, 1.0],
        _ => [0.653, 0.76, 0.56, 1.0],
    }
}

fn hide(bar: Div, elements: &[[u64; 4]]) -> Div {
    let g = Gpui;
    let mut hidden = g.style(g.div(), |style| style.put(style.layout.display, 3u8));
    for &element in elements {
        hidden = g.push_any(hidden, element);
    }
    g.child(bar, hidden)
}

fn notice_bar(notice: &crate::plugin_api::notices::Notice) -> Div {
    let g = Gpui;
    let bg = banner_bg(&notice.color);
    let label = &notice.message;
    let action_label = &notice.button_text;

    let bar = g.style(g.flex(g.div()), |style| {
        style.width(1.0);
        style.background(bg);
        style.px::<4>(style.layout.padding, 6.0);
        style.px::<2>(style.layout.gap, 10.0);
        style.put(style.layout.align_items, 4u8); // Center
        style.put(style.layout.justify_content, 4u8); // Center
    });

    let msg = g.style(g.text(label, 13.0, 600.0, [0.0, 0.0, 1.0, 1.0]), |style| {
        style.flex_shrink(1.0);
        style.px::<1>(style.layout.min_size, 0.0);
    });
    let bar = g.child(bar, msg);

    let bar = g.button_for_icon_owned(
        bar,
        NOTICE_ACTION_ID,
        &notice.id,
        action_label,
        1,
        0,
        None,
        on_notice_action,
    );

    let glyph = g.hover_icon("icons/XSmall.svg", 16.0, [0.0, 0.0, 1.0, 0.7], [0.0, 0.0, 1.0, 1.0]);
    let close = g.slot_glyph_button_owned(
        NOTICE_DISMISS_ID,
        &notice.id,
        "Dismiss",
        glyph,
        24.0,
        4.0,
        None,
        on_notice_dismiss,
    );
    let corner = g.style(g.div(), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, 6.0);
        style.px::<1>(style.layout.inset + 8, 8.0);
    });
    g.child(bar, g.child(corner, close))
}

extern "C" fn frame_notices_post(out: *mut FrameNotices) {
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: the original initialized `out`, a `Vec<AnyElement>` followed by its shown flag.
    let notices = unsafe { &mut *out };
    let Some(notice) = crate::plugin_api::notices::current_notice() else {
        return;
    };
    if notices.shown > 1
        || notices.len > notices.cap
        || notices.cap > 1024
        || (notices.len > 0 && (notices.ptr.is_null() || !notices.ptr.is_aligned()))
    {
        return;
    }
    let mut bar = notice_bar(&notice);
    if notices.len != 0 {
        // SAFETY: the Vec holds `len` initialized elements, moved into the bar before the reset.
        bar = hide(bar, unsafe { std::slice::from_raw_parts(notices.ptr, notices.len) });
    }
    if notices.cap == 0 {
        let ptr = gpui::allocate(8, size_of::<[u64; 4]>()).cast::<[u64; 4]>();
        if ptr.is_null() {
            return;
        }
        notices.ptr = ptr;
        notices.cap = 1;
    }
    Gpui.into_any(bar, notices.ptr.cast());
    notices.len = 1;
    notices.shown = 1;
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_frame_notices_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_frame_notices_entry",
    ".p2align 2",
    "_eq_frame_notices_entry:",
    "    stp x29, x30, [sp, #-32]!",
    "    mov x29, sp",
    "    str x19, [sp, #16]",
    "    mov x19, x8",
    "    adrp x16, {tramp}@PAGE",
    "    ldr x16, [x16, {tramp}@PAGEOFF]",
    "    blr x16",
    "    mov x0, x19",
    "    bl {post}",
    "    ldr x19, [sp, #16]",
    "    ldp x29, x30, [sp], #32",
    "    ret",
    tramp = sym BANNER_TRAMP,
    post = sym frame_notices_post,
);

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C-unwind" fn detour(out: *mut FrameNotices, window: usize, context: usize) -> *mut FrameNotices {
    type Render = extern "C-unwind" fn(*mut FrameNotices, usize, usize) -> *mut FrameNotices;
    // SAFETY: the checked renderer initializes this tuple and uses three Win64 arguments.
    let original: Render = unsafe { std::mem::transmute(BANNER_TRAMP.load(Ordering::Acquire)) };
    original(out, window, context);
    frame_notices_post(out);
    out
}

#[cfg(all(not(windows), target_arch = "x86_64"))]
type Render = extern "C-unwind" fn(*mut FrameNotices, usize, usize, usize, usize) -> *mut FrameNotices;

#[cfg(all(not(windows), target_arch = "x86_64"))]
extern "C-unwind" fn detour(out: *mut FrameNotices, a: usize, b: usize, c: usize, d: usize) -> *mut FrameNotices {
    // SAFETY: set before the entry is patched.
    let original: Render = unsafe { std::mem::transmute(BANNER_TRAMP.load(Ordering::Acquire)) };
    original(out, a, b, c, d);
    frame_notices_post(out);
    out
}

pub fn install(image: &Image) -> String {
    use crate::utils::hook::Hook;
    let target = match entry(image) {
        Ok(target) => target,
        Err(err) => return format!("banner: {err}"),
    };
    #[cfg(target_arch = "aarch64")]
    let detour = eq_frame_notices_entry as *const () as usize;
    #[cfg(target_arch = "x86_64")]
    let detour = detour as *const () as usize;
    // SAFETY: the located target writes the notice tuple to its return slot. The detour
    // forwards the calling convention selected for this platform.
    let hook = match unsafe { Hook::install(target, detour, &BANNER_TRAMP) } {
        Ok(h) => h,
        Err(err) => return format!("banner: hook install failed at {target:#x}: {err}"),
    };
    std::mem::forget(hook);
    format!("banner: hooked the frame notices at {:#x}", target - image.base)
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_global_banner_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = super::entry(&image).ok();
            Pins::open(&image, "banner").pin("frame_notices", found.map(|at| Address(at - image.base)));
        }
    }
}
