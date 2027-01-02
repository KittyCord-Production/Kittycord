// App's open_url, reveal_path and write_to_clipboard, which go through the Rc<dyn Platform> App keeps.

use core::ffi::c_void;
use core::mem::transmute;
use core::ops::ControlFlow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use crate::patches::locate::functions_referencing;
use crate::patches::middle_click_tweaks::{OpenUrl, locate_middle_click_tweaks, locate_open_url};
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Target};

// Phoenix's trait objects keep their methods within this many bytes of the vtable start.
const VTABLE_SPAN: usize = 0x400;

struct Platform {
    field: usize,
    vtable: usize,
    open_url: usize,
    reveal_path: usize,
    new_string: usize,
    write: usize,
    detach: usize,
    location: usize,
}

static PLATFORM: OnceLock<Platform> = OnceLock::new();

// An App method that only forwards to its platform loads the Rc<dyn Platform> at field, the vtable's align, then
// jumps through the method's slot.
fn forwarded(image: &Image, thunk: usize) -> Option<(usize, usize)> {
    let mut loads = Vec::new();
    for insn in ops::code(image, thunk, thunk + 0x40).into_iter().take(12) {
        match insn.op {
            Op::Load { mem, .. } => loads.push(mem.offset),
            Op::Jump(Target::Memory(mem)) => {
                loads.push(mem.offset);
                break;
            }
            Op::Jump(_) => break,
            Op::Call(_) | Op::Branch(_) | Op::Return | Op::Trap => return None,
            _ => {}
        }
    }
    let [field, vtable, 0x10, slot] = loads[..] else {
        return None;
    };
    (vtable == field + 8).then_some((usize::try_from(field).ok()?, usize::try_from(slot).ok()?))
}

// A function one step up: its direct callers, and the spawners of a future whose poll function it is. A future's
// vtable holds drop, size and align before poll, so the poll's pointer sits 0x18 past a lea in its spawner.
fn up(image: &Image, function: usize) -> Vec<usize> {
    let mut found: Vec<usize> = image
        .callers(function)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    for slot in image.pointer_refs(function) {
        found.extend(
            image
                .lea_refs(slot - 0x18)
                .into_iter()
                .filter_map(|site| image.function_start(site)),
        );
    }
    found.sort_unstable();
    found.dedup();
    found
}

// Climbing up from code a platform method runs, the slots in a plain vtable whose method reaches that code. A plain
// vtable is one a function pointer sits in that is not a future's own vtable, whose drop sits 0x18 before its poll.
// With a vtable range the search keeps only slots inside it.
fn methods_above(image: &Image, start: usize, vtable: Option<(usize, usize)>) -> BTreeSet<usize> {
    let mut seen = BTreeSet::new();
    let mut frontier = vec![start];
    let mut hits = BTreeSet::new();
    for _ in 0..32 {
        let mut next = Vec::new();
        for function in frontier {
            if !seen.insert(function) {
                continue;
            }
            let mut is_method = false;
            for slot in image.pointer_refs(function) {
                let in_vtable = match vtable {
                    Some((base, end)) => (base..end).contains(&slot),
                    None => image.lea_refs(slot - 0x18).is_empty(),
                };
                if in_vtable {
                    hits.insert(slot);
                    is_method = true;
                }
            }
            if !is_method {
                next.extend(up(image, function));
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    hits
}

// The start of the vtable a slot sits in, the nearest address before it that is referenced by a lea.
fn vtable_start(image: &Image, slot: usize) -> Option<usize> {
    (0..VTABLE_SPAN)
        .step_by(size_of::<usize>())
        .map(|back| slot - back)
        .find(|&at| !image.lea_refs(at).is_empty())
}

fn locate(image: &Image, read: usize) -> Result<Platform, String> {
    let (field, read_slot) =
        forwarded(image, read).ok_or("App::read_from_clipboard does not forward to its platform")?;
    let mut copies: Vec<(usize, usize, usize, usize)> = Vec::new();
    for function in functions_referencing(image, b"COPIED_TEXT") {
        let Some((start, end)) = image.function_bounds(function) else {
            continue;
        };
        let calls = image.branches(start, end, Callees::CALLS);
        let Some(at) = calls
            .iter()
            .position(|&(_, to)| forwarded(image, to).is_some_and(|(from, _)| from == field))
        else {
            continue;
        };
        let (Some(&(_, new_string)), Some(&(detach_at, detach))) = (
            at.checked_sub(1).and_then(|before| calls.get(before)),
            calls.get(at + 1),
        ) else {
            continue;
        };
        let mut location = None;
        flow::walk::<()>(image, start, end, |insn, state| {
            if insn.at != detach_at {
                return ControlFlow::Continue(());
            }
            if let Value::Address(at) = state.argument(2) {
                location = Some(at);
            }
            ControlFlow::Break(())
        });
        if let Some(location) = location {
            copies.push((new_string, calls[at].1, detach, location));
        }
    }
    let mut calls: Vec<(usize, usize, usize)> = copies
        .iter()
        .map(|&(new, write, detach, _)| (new, write, detach))
        .collect();
    calls.sort_unstable();
    calls.dedup();
    let [(new_string, write, detach)] = calls[..] else {
        return Err(format!(
            "App::write_to_clipboard in the copy helper not unique ({} matches)",
            calls.len()
        ));
    };
    let (_, write_slot) = forwarded(image, write).ok_or("App::write_to_clipboard does not forward to its platform")?;
    let location = copies[0].3;

    let open = if image.arm64 {
        locate_middle_click_tweaks(image)?.mac_open_url
    } else {
        match locate_open_url(image)? {
            OpenUrl::Target(at) | OpenUrl::Platform(at) => at,
        }
    };
    let reveal: Vec<usize> = if image.read(image.base, 2) == Some(&b"MZ"[..]) {
        image
            .find(b"Revealing path ")
            .into_iter()
            .flat_map(|at| image.lea_refs(at - 1))
            .filter_map(|site| image.function_start(site))
            .collect()
    } else if image.arm64 {
        functions_referencing(image, b"selectFile:inFileViewerRootedAtPath:\0")
            .into_iter()
            .flat_map(|shim| image.callers(shim))
            .filter_map(|site| image.function_start(site))
            .collect()
    } else {
        functions_referencing(image, b"OpenDirectory").into_iter().collect()
    };
    if read_slot >= VTABLE_SPAN || write_slot >= VTABLE_SPAN {
        return Err("App's clipboard methods do not forward through the platform vtable".to_owned());
    }
    // The platform vtable holds open_url, and from its reveal_path slot the reveal opener is reached. A Rust trait
    // object's vtable starts with drop, size and a power-of-two align, and the read and write the clipboard methods
    // forward to land on functions here too.
    let mut by_vtable: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for slot in methods_above(image, open, None) {
        if let Some(vtable) = vtable_start(image, slot) {
            by_vtable.entry(vtable).or_default().insert(slot);
        }
    }
    let mut platforms: Vec<(usize, usize, usize)> = by_vtable
        .into_iter()
        .filter(|&(vtable, _)| {
            let align = image.read_uint(vtable + 0x10, size_of::<usize>()).unwrap_or(0);
            align.is_power_of_two()
                && align <= 0x1000
                && [read_slot, write_slot].iter().all(|&slot| {
                    image
                        .read_uint(vtable + slot, size_of::<usize>())
                        .is_some_and(|f| f > image.base)
                })
        })
        .filter_map(|(vtable, open_slots)| {
            let mut reveal_slots: BTreeSet<usize> = reveal
                .iter()
                .flat_map(|&at| methods_above(image, at, Some((vtable, vtable + VTABLE_SPAN))))
                .collect();
            for open_slot in &open_slots {
                reveal_slots.remove(open_slot);
            }
            let [reveal_slot] = reveal_slots.into_iter().collect::<Vec<_>>()[..] else {
                return None;
            };
            let open_slot = *open_slots.iter().find(|&&slot| slot != reveal_slot)?;
            Some((vtable, open_slot, reveal_slot))
        })
        .collect();
    platforms.sort_unstable();
    platforms.dedup();
    let [(vtable, open_slot, reveal_slot)] = platforms[..] else {
        return Err(format!(
            "the platform vtable with open_url and reveal_path is not unique ({} found)",
            platforms.len()
        ));
    };
    Ok(Platform {
        field,
        vtable,
        open_url: open_slot - vtable,
        reveal_path: reveal_slot - vtable,
        new_string,
        write,
        detach,
        location,
    })
}

pub(super) fn prepare(image: &Image, read: usize) -> Result<(), String> {
    let platform = locate(image, read)?;
    let _ = PLATFORM.set(platform);
    Ok(())
}

pub fn ready() -> bool {
    PLATFORM.get().is_some()
}

/// # Safety
/// On the main thread, with the live App that an app task or a click handler gets.
unsafe fn call(app: *mut c_void, slot: fn(&Platform) -> usize, bytes: &[u8]) -> bool {
    let Some(platform) = PLATFORM.get() else {
        return false;
    };
    // SAFETY: App holds its Rc<dyn Platform> at the located field. The vtable check proves the platform is the one
    // whose methods were located, and RcBox puts the value after its two counts, aligned as the vtable says.
    unsafe {
        let field = app.cast::<u8>().add(platform.field).cast::<usize>();
        let (rc, vtable) = (field.read(), field.add(1).read());
        if vtable != platform.vtable {
            return false;
        }
        let align = (vtable as *const usize).add(2).read();
        let data = rc + ((align - 1) & !15) + 16;
        let method: extern "C" fn(usize, *const u8, usize) =
            transmute((vtable as *const usize).add(slot(platform) / size_of::<usize>()).read());
        method(data, bytes.as_ptr(), bytes.len());
    }
    true
}

/// # Safety
/// As for `call`.
pub unsafe fn open_url(app: *mut c_void, url: &str) -> bool {
    // SAFETY: the caller's guarantee.
    unsafe { call(app, |platform| platform.open_url, url.as_bytes()) }
}

/// # Safety
/// As for `call`.
pub unsafe fn reveal_path(app: *mut c_void, path: &Path) -> bool {
    // SAFETY: the caller's guarantee.
    unsafe {
        call(
            app,
            |platform| platform.reveal_path,
            path.as_os_str().as_encoded_bytes(),
        )
    }
}

/// # Safety
/// As for `call`.
pub unsafe fn write_to_clipboard(app: *mut c_void, text: &str) -> bool {
    let Some(platform) = PLATFORM.get() else {
        return false;
    };
    let bytes = if text.is_empty() {
        core::ptr::dangling_mut()
    } else {
        super::allocate(1, text.len())
    };
    if bytes.is_null() {
        return false;
    }
    let mut string = [text.len(), bytes as usize, text.len()];
    let (mut item, mut task) = ([0usize; 3], [0usize; 8]);
    // SAFETY: bytes holds text.len() bytes from Phoenix's allocator. ClipboardItem::new_string takes the String,
    // App::write_to_clipboard the item and the copy helper's detach the Task it returns, each as Phoenix's own copy
    // helper passes them. The Task is far smaller than its buffer.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), bytes, text.len());
        #[cfg(not(target_arch = "aarch64"))]
        {
            transmute::<usize, extern "C" fn(*mut [usize; 3], *mut [usize; 3])>(platform.new_string)(
                &mut item,
                &mut string,
            );
            transmute::<usize, extern "C" fn(*mut [usize; 8], *mut c_void, *mut [usize; 3])>(platform.write)(
                &mut task, app, &mut item,
            );
        }
        #[cfg(target_arch = "aarch64")]
        {
            arm64::call_sret(
                platform.new_string,
                item.as_mut_ptr().cast(),
                [string.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
            arm64::call_sret(
                platform.write,
                task.as_mut_ptr().cast(),
                [app as usize, item.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0],
            );
        }
        transmute::<usize, extern "C" fn(*mut [usize; 8], *mut c_void, usize)>(platform.detach)(
            &mut task,
            app,
            platform.location,
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn locates_the_platform_calls() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (read, ..) = super::super::prepare_clipboard(&image).unwrap();
            let platform = locate(&image, read).unwrap();
            let mut pins = Pins::open(&image, "gpui.platform");
            pins.pin("field_offset", Offset(platform.field));
            pins.address("vtable", platform.vtable);
            pins.pin("open_url_offset", Offset(platform.open_url));
            pins.pin("reveal_path_offset", Offset(platform.reveal_path));
            pins.address("new_string", platform.new_string);
            pins.address("write", platform.write);
            pins.address("detach", platform.detach);
            pins.address("location", platform.location);
        }
    }
}
