use std::collections::BTreeSet;
use std::sync::OnceLock;

use iced_x86::{Mnemonic, OpKind, Register};

use super::super::surface_native_hits::Records;
use super::locate::body;
use crate::utils::image::Image;

static LAYOUT: OnceLock<usize> = OnceLock::new();
static RENDERED_HITS: OnceLock<Records> = OnceLock::new();

pub(super) fn prepare(image: &Image) -> Result<(), &'static str> {
    if let Ok(hits) = Records::resolve(image) {
        let _ = RENDERED_HITS.set(hits);
    }
    LAYOUT
        .set(locate(image).ok_or("GPUI Div hitbox state unavailable")?)
        .map_err(|_| "target layout already initialized")
}

#[test]
fn surface_targets_locate_the_rendered_gpui_hitboxes() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    assert!(Records::resolve(&image).is_ok());
}

pub(in crate::components::gpui) unsafe fn rendered_hits(
    window: usize,
) -> Option<impl Iterator<Item = (usize, [f32; 4])>> {
    // SAFETY: GPUI owns the rendered Window passed by this native callback.
    unsafe { RENDERED_HITS.get()?.bounds(window) }
}

pub(in crate::components::gpui) fn available() -> bool {
    LAYOUT.get().is_some()
}

pub(in crate::components::gpui) fn cache_available() -> bool {
    RENDERED_HITS.get().is_some()
}

pub(super) fn locate(image: &Image) -> Option<usize> {
    // Div's cached-view prepaint copies its Option<Hitbox> to the caller's
    // result. Check the niche test and both result-copy paths.
    let owners = |column| -> BTreeSet<_> {
        image
            .column_refs(b"elements/div/discord_cached_views.rs", column)
            .into_iter()
            .filter_map(|at| image.function_start(at))
            .collect()
    };
    let a = owners(28);
    let b = owners(35);
    let mut layouts = a.intersection(&b).filter_map(|&function| {
        let code = body(image, function)?;
        let out = code
            .iter()
            .take(24)
            .find(|ins| {
                ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == Register::RCX && ins.op0_register().is_gpr64()
            })?
            .op0_register();
        let tails: Vec<_> = code
            .windows(3)
            .filter_map(|ops| {
                let [head, tag, store] = ops else { return None };
                (head.mnemonic() == Mnemonic::Movups
                    && head.op0_kind() == OpKind::Memory
                    && head.memory_base() == out
                    && head.memory_displacement64() == 0
                    && tag.mnemonic() == Mnemonic::Movzx
                    && tag.op1_kind() == OpKind::Memory
                    && tag.memory_base() == Register::RBP
                    && tag.memory_size().size() == 1
                    && store.mnemonic() == Mnemonic::Mov
                    && store.op0_kind() == OpKind::Memory
                    && store.memory_base() == out
                    && store.memory_size().size() == 1
                    && store.op1_register().full_register() == tag.op0_register().full_register())
                .then_some((tag.memory_displacement64(), store.memory_displacement64() as usize))
            })
            .collect();
        let &[first, second] = tails.as_slice() else {
            return None;
        };
        if first != second || first.1 < size_of::<usize>() {
            return None;
        }
        code.iter()
            .any(|ins| {
                ins.mnemonic() == Mnemonic::Cmp
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_base() == Register::RBP
                    && ins.memory_displacement64() == first.0
                    && ins.op1_kind() == OpKind::Immediate8
                    && ins.immediate8() == u8::MAX
            })
            .then_some(first.1)
    });
    let field = layouts.next()?;
    layouts.next().is_none().then_some(field)
}

pub(super) unsafe fn hitbox(prepaint: *const u8) -> Option<usize> {
    let tag = *LAYOUT.get()?;
    if prepaint.is_null() {
        return None;
    }
    // SAFETY: the caller just returned from GPUI's Div prepaint. Its verified
    // discriminator precedes the read of the possibly absent HitboxId.
    unsafe { (prepaint.add(tag).read() != u8::MAX).then(|| prepaint.cast::<usize>().read_unaligned()) }
}
