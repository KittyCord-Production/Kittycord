use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{BL_CALLS, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Arm64Jumps, Arm64Rule, Callees, Image, Reach, Slots};
use crate::utils::ops::Op;

static APP_VISIBLE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static VIDEO_VISIBLE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CALLS_VIS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static VIDEO_POLICY_VIS_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub struct NeverPausePreviewsTargets {
    pub set_app_visible: usize,
    pub set_window_visible: usize,
    pub calls_visibility_update: Option<usize>,
    pub video_policy_set_app_visible: Option<usize>,
}

pub fn locate_never_pause_previews(image: &Image) -> Result<NeverPausePreviewsTargets, String> {
    let unique = |needle: &[u8], label: &str| {
        let hits: Vec<usize> = functions_referencing(image, needle).into_iter().collect();
        match hits[..] {
            [only] => Ok(only),
            _ => Err(format!("{label} not unique ({} matches)", hits.len())),
        }
    };
    let calls = |start: usize, end: usize| -> Vec<usize> {
        image
            .branches(start, end, BL_CALLS)
            .into_iter()
            .map(|(_, target)| target)
            .collect()
    };
    let before_exit = Callees {
        arm64: Arm64Rule {
            jumps: Arm64Jumps::EndWalkOutside,
            ..BL_CALLS.arm64
        },
        reach: Reach::FirstReturn,
        ..BL_CALLS
    };
    let calls_before_ret = |func: usize| image.callees(func, before_exit);
    let set_app_visible = *calls_before_ret(unique(b"app: client told app visibility", "app visibility log")?)
        .last()
        .ok_or("app visibility log makes no call")?;
    // `set_video_pip_open` sends `SetPipOpen` to the video actor, `set_window_visible` sends through the same call.
    let pip_open = *calls_before_ret(unique(b"video: picture in picture reported", "video pip anchor")?)
        .last()
        .ok_or("video pip anchor makes no call")?;
    let sends: Vec<usize> = calls_before_ret(pip_open)
        .into_iter()
        .filter_map(|sender| image.function_bounds(sender))
        .filter(|(start, end)| end - start < 0x60)
        .flat_map(|(start, end)| calls(start, end))
        .collect();
    let (voice, voice_end) = image
        .function_bounds(unique(b"voice: app visibility changed", "voice visibility log")?)
        .ok_or("voice visibility log missing bounds")?;
    let mut loaded = Vec::new();
    flow::walk::<()>(image, voice, voice_end, |insn, state| {
        if let Op::Load { mem, .. } = insn.op
            && let Value::Static(slot) = state.load(mem, 0, 8)
        {
            loaded.extend(image.slot(slot, Slots::InImage));
        }
        ControlFlow::Continue(())
    });
    let mut senders: Vec<usize> = calls(voice, voice_end)
        .into_iter()
        .chain(loaded)
        .filter(|&sender| {
            image
                .function_bounds(sender)
                .is_some_and(|(start, end)| calls(start, end).iter().any(|c| sends.contains(c)))
        })
        .collect();
    senders.sort_unstable();
    senders.dedup();
    let [set_window_visible] = senders[..] else {
        return Err(format!(
            "VideoWants::set_window_visible not unique ({} matches)",
            senders.len()
        ));
    };
    let pair = locate_never_pause_previews_x86(image).ok();
    Ok(NeverPausePreviewsTargets {
        set_app_visible: x86_entry(image, set_app_visible, 2)?,
        set_window_visible: x86_entry(image, set_window_visible, 2)?,
        calls_visibility_update: pair.map(|(calls, _)| calls),
        video_policy_set_app_visible: pair.map(|(_, policy)| policy),
    })
}

pub fn locate_never_pause_previews_x86(image: &Image) -> Result<(usize, usize), String> {
    let unique = |needle: &[u8], label: &str| {
        let hits: Vec<usize> = functions_referencing(image, needle).into_iter().collect();
        match hits[..] {
            [only] => Ok(only),
            _ => Err(format!("{label} not unique ({} matches)", hits.len())),
        }
    };
    let calls = unique(b"video: app visibility for calls changed", "calls visibility update")?;
    let policy = unique(
        b"video policy: hidden-app timer started",
        "video policy set_app_visible",
    )?;
    Ok((x86_entry(image, calls, 2)?, x86_entry(image, policy, 4)?))
}

extern "C-unwind" fn calls_visibility_update_detour(state: *mut c_void, popouts_visible: usize) {
    // When `popouts_visible != 0`, `window_visibility` keeps `calls_visible = true`, preventing
    // both the `"Paused to save resources"` overlay and the downstream media-engine pause.
    let effective = if settings_model::get_or("plugins.NeverPausePreviews.enabled", false) {
        popouts_visible.max(1)
    } else {
        popouts_visible
    };
    let orig = CALLS_VIS_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, usize) = unsafe { std::mem::transmute(orig) };
    f(state, effective);
}

extern "C-unwind" fn video_policy_set_app_visible_detour(
    policy: *mut c_void,
    visible: u8,
    now_a: u64,
    now_b: u64,
) -> u8 {
    let effective = if settings_model::get_or("plugins.NeverPausePreviews.enabled", false) {
        1
    } else {
        visible
    };
    let orig = VIDEO_POLICY_VIS_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, u8, u64, u64) -> u8 = unsafe { std::mem::transmute(orig) };
    f(policy, effective, now_a, now_b)
}

extern "C-unwind" fn app_visible_detour(client: *const c_void, visible: u8) {
    let effective = if settings_model::get_or("plugins.NeverPausePreviews.enabled", false) {
        1
    } else {
        visible
    };
    let orig = APP_VISIBLE_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*const c_void, u8) = unsafe { std::mem::transmute(orig) };
    f(client, effective);
}

extern "C-unwind" fn video_visible_detour(actor: *const c_void, visible: u8) {
    let effective = if settings_model::get_or("plugins.NeverPausePreviews.enabled", false) {
        1
    } else {
        visible
    };
    let orig = VIDEO_VISIBLE_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*const c_void, u8) = unsafe { std::mem::transmute(orig) };
    f(actor, effective);
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> Vec<String> {
    let mut lines = Vec::new();

    match locate_never_pause_previews(image) {
        Ok(targets) => {
            let ha = unsafe {
                Hook::install(
                    targets.set_app_visible,
                    app_visible_detour as *const () as usize,
                    &APP_VISIBLE_TRAMP,
                )
            };
            let hb = unsafe {
                Hook::install(
                    targets.set_window_visible,
                    video_visible_detour as *const () as usize,
                    &VIDEO_VISIBLE_TRAMP,
                )
            };
            match (ha, hb) {
                (Ok(ha), Ok(hb)) => {
                    std::mem::forget(ha);
                    std::mem::forget(hb);
                    let mut extra = String::new();
                    if let Some(cv) = targets.calls_visibility_update
                        && let Ok(hc) = unsafe {
                            Hook::install(
                                cv,
                                calls_visibility_update_detour as *const () as usize,
                                &CALLS_VIS_TRAMP,
                            )
                        }
                    {
                        std::mem::forget(hc);
                        extra.push_str(&format!(", calls_vis={:#x}", cv - image.base));
                    }
                    if let Some(vp) = targets.video_policy_set_app_visible
                        && let Ok(hv) = unsafe {
                            Hook::install(
                                vp,
                                video_policy_set_app_visible_detour as *const () as usize,
                                &VIDEO_POLICY_VIS_TRAMP,
                            )
                        }
                    {
                        std::mem::forget(hv);
                        extra.push_str(&format!(", video_policy={:#x}", vp - image.base));
                    }
                    lines.push(format!(
                        "NeverPausePreviews: hooked set_app_visible at {:#x} and set_window_visible at {:#x}{extra}",
                        targets.set_app_visible - image.base,
                        targets.set_window_visible - image.base,
                    ));
                }
                (ra, rb) => lines.push(format!(
                    "NeverPausePreviews: hook failed (app={:?}, video={:?})",
                    ra.err(),
                    rb.err()
                )),
            }
        }
        Err(e) => lines.push(format!("NeverPausePreviews: {e}")),
    }

    lines
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> Vec<String> {
    let mut lines = Vec::new();

    match locate_never_pause_previews_x86(image) {
        // SAFETY: both targets start the functions that log their visibility strings, and each detour
        // forwards every argument its target reads.
        Ok((calls, policy)) => match unsafe {
            Hook::install_all(&[
                (
                    calls,
                    calls_visibility_update_detour as *const () as usize,
                    &CALLS_VIS_TRAMP,
                ),
                (
                    policy,
                    video_policy_set_app_visible_detour as *const () as usize,
                    &VIDEO_POLICY_VIS_TRAMP,
                ),
            ])
        } {
            Ok(()) => lines.push(format!(
                "NeverPausePreviews: hooked calls visibility at {:#x} and video policy at {:#x}",
                calls - image.base,
                policy - image.base
            )),
            Err((idx, e)) => lines.push(format!("NeverPausePreviews: hook {idx} failed: {e}")),
        },
        Err(e) => lines.push(format!("NeverPausePreviews: {e}")),
    }

    match locate_never_pause_previews(image) {
        // SAFETY: both targets take (self, visible) and the detours forward both.
        Ok(t) => match unsafe {
            Hook::install_all(&[
                (
                    t.set_app_visible,
                    app_visible_detour as *const () as usize,
                    &APP_VISIBLE_TRAMP,
                ),
                (
                    t.set_window_visible,
                    video_visible_detour as *const () as usize,
                    &VIDEO_VISIBLE_TRAMP,
                ),
            ])
        } {
            Ok(()) => lines.push(format!(
                "NeverPausePreviews: hooked set_app_visible at {:#x} and set_window_visible at {:#x}",
                t.set_app_visible - image.base,
                t.set_window_visible - image.base
            )),
            Err((idx, e)) => lines.push(format!("NeverPausePreviews: hook {idx} failed: {e}")),
        },
        Err(e) => lines.push(format!("NeverPausePreviews: {e}")),
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "never_pause_previews");
            if !image.arm64 {
                let previews = locate_never_pause_previews_x86(&image).ok();
                pins.pin("calls_visibility_update", previews.map(|(calls, _)| at(calls)));
                pins.pin("video_policy_set_app_visible", previews.map(|(_, policy)| at(policy)));
            }
            let previews = locate_never_pause_previews(&image).ok();
            pins.pin("set_app_visible", previews.map(|t| at(t.set_app_visible)));
            pins.pin("set_window_visible", previews.map(|t| at(t.set_window_visible)));
        }
    }
}
