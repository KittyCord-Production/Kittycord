use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::locate::{functions_referencing, read_u32, x86_code, x86_entry, x86_has_immediate};
use crate::api::{SharedString, settings_model};
use crate::components::gpui::{self, Gpui};
use crate::plugins::natives;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

const ROW: usize = 0x2c8;
const OLD_ROW: usize = 0x2e0;
const BUTTON: usize = 0x58;
const NAMED_INTEGER: u8 = 5;

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static TOGGLED: LazyLock<Mutex<HashMap<u64, bool>>> = LazyLock::new(Mutex::default);
static CLICKS: LazyLock<Mutex<HashMap<u64, usize>>> = LazyLock::new(Mutex::default);
static SHOWN: Mutex<Option<(Instant, Vec<u64>)>> = Mutex::new(None);

#[repr(C, align(8))]
struct Row<const SIZE: usize>([u8; SIZE]);

#[repr(C)]
struct Button {
    id_kind: u8,
    id: u64,
    id_name: SharedString,
    label: SharedString,
    click: *const Click,
    click_vtable: *const Vtable,
    icon: u16,
    flags: [u8; 6],
}

const _: () = assert!(size_of::<Button>() == BUTTON);

#[repr(C)]
struct Click {
    strong: usize,
    weak: usize,
    upload: u64,
}

#[repr(C)]
struct Vtable {
    drop: usize,
    size: usize,
    align: usize,
    call: [*const c_void; 3],
}

// SAFETY: the vtable contains only immutable function pointers and layout data.
unsafe impl Sync for Vtable {}

static CLICK: Vtable = Vtable {
    drop: 0,
    size: size_of::<u64>(),
    align: align_of::<u64>(),
    call: [clicked as *const c_void; 3],
};

fn anonymised(upload: u64) -> bool {
    TOGGLED
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&upload)
        .copied()
        .unwrap_or_else(|| settings_model::get_or("plugins.AnonymiseFileNames.anonymiseByDefault", true))
}

unsafe extern "C-unwind" fn clicked(upload: *const u64, _event: *const c_void, window: *mut c_void, app: *mut c_void) {
    // SAFETY: the Rc's value is the upload id the button was built for.
    let upload = unsafe { upload.read() };
    let next = !anonymised(upload);
    TOGGLED
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(upload, next);
    gpui::with_window(app, window, || Gpui::notify_current_view(app));
}

fn button(upload: u64) -> Option<Button> {
    let on = anonymised(upload);
    let path = if on { "icons/ShieldUser.svg" } else { "icons/IdCard.svg" };
    let icon = gpui::ICONS.get()?.iter().find(|(name, _)| name == path)?.1;
    let click = *CLICKS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .entry(upload)
        .or_insert_with(|| {
            Box::leak(Box::new(Click {
                strong: 1 << 32,
                weak: 1 << 32,
                upload,
            })) as *const Click as usize
        });
    Some(Button {
        id_kind: NAMED_INTEGER,
        id: upload,
        id_name: SharedString::new("tile-anonymise"),
        label: SharedString::new(if on {
            "Using anonymous file name"
        } else {
            "Using normal file name"
        }),
        click: click as *const Click,
        click_vtable: &CLICK,
        icon,
        flags: [0; 6],
    })
}

type AddButton<const SIZE: usize> = extern "C-unwind" fn(*mut Row<SIZE>, *mut Button) -> Row<SIZE>;

extern "C-unwind" fn detour<const SIZE: usize>(row: *mut Row<SIZE>, added: *mut Button) -> Row<SIZE> {
    // SAFETY: set before the entry is patched.
    let original: AddButton<SIZE> = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    // SAFETY: Phoenix moves an initialized button in, and a SharedString tagged 0x18 is a &'static str.
    let upload = unsafe {
        let name = added.cast::<u8>().add(std::mem::offset_of!(Button, id_name));
        let spoiler = (*added).id_kind == NAMED_INTEGER && name.read() == 0x18 && {
            let [ptr, len] = name.add(8).cast::<[usize; 2]>().read();
            std::slice::from_raw_parts(ptr as *const u8, len) == b"tile-spoiler"
        };
        spoiler.then(|| (*added).id)
    };
    if let Some(upload) = upload {
        let mut shown = SHOWN.lock().unwrap_or_else(|err| err.into_inner());
        let (at, uploads) = shown.get_or_insert_with(|| (Instant::now(), Vec::new()));
        if at.elapsed() > Duration::from_millis(20) {
            uploads.clear();
        }
        *at = Instant::now();
        if !uploads.contains(&upload) {
            uploads.push(upload);
        }
    }
    let ours = upload
        .filter(|_| settings_model::get_or("plugins.AnonymiseFileNames.enabled", false))
        .and_then(button);
    let Some(mut ours) = ours else {
        return original(row, added);
    };
    let mut row = original(row, &mut ours);
    original(&mut row, added)
}

fn locate(image: &Image) -> Result<(usize, usize), String> {
    let bars = functions_referencing(image, b"tile-action-bar");
    let mut found: Vec<(usize, usize)> = Vec::new();
    for tile in functions_referencing(image, b"tile-spoiler")
        .into_iter()
        .filter(|tile| bars.contains(tile))
    {
        let (start, end) = image.function_bounds(tile).ok_or("upload tile has no bounds")?;
        let calls: Vec<usize> = image
            .branches(start, end, Callees::CALLS)
            .into_iter()
            .map(|(_, target)| target)
            .collect();
        let mut uses: BTreeMap<usize, usize> = BTreeMap::new();
        for target in calls {
            *uses.entry(target).or_default() += 1;
        }
        found.extend(uses.into_iter().filter(|&(_, count)| count >= 3).filter_map(|(target, _)| {
            let (start, end) = image.function_bounds(target)?;
            let holds = |value: usize| {
                if image.arm64 {
                    (start..end).step_by(4).any(|pc| {
                        read_u32(image, pc)
                            .is_some_and(|word| matches!(arm64::decode(word, pc), Ins::Mov { imm, .. } if imm == value as u64))
                    })
                } else {
                    x86_code(image, start, end).iter().any(|ins| x86_has_immediate(ins, value as u64))
                }
            };
            let row = [ROW, OLD_ROW].into_iter().find(|&size| holds(size))?;
            (end - start < 0x200 && holds(BUTTON)).then_some((target, row))
        }));
    }
    found.sort_unstable();
    found.dedup();
    let [(add, row)] = found[..] else {
        return Err(format!("add button not unique ({} matches)", found.len()));
    };
    Ok((x86_entry(image, add, 3)?, row))
}

pub fn install(image: &Image) -> String {
    let (target, row) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("AnonymiseFileNames: {err}"),
    };
    let detour = if row == ROW {
        detour::<ROW> as *const () as usize
    } else {
        detour::<OLD_ROW> as *const () as usize
    };
    // SAFETY: the target adds a button to an action row and returns the row, and the detour forwards both arguments
    // and returns a row of the size the target copies.
    match unsafe { Hook::install(target, detour, &TRAMPOLINE) } {
        Ok(_) => {
            natives::register("anonymisedUploads", |_| {
                let shown = SHOWN.lock().unwrap_or_else(|err| err.into_inner());
                let uploads = shown.as_ref().map_or(&[][..], |(_, uploads)| uploads);
                Ok(uploads.iter().map(|&upload| Value::Bool(anonymised(upload))).collect())
            });
            format!(
                "AnonymiseFileNames: hooked the upload buttons at {:#x}",
                target - image.base
            )
        }
        Err(err) => format!("AnonymiseFileNames: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_upload_buttons() {
        use crate::utils::pins::Pins;
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (found, _) = super::locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            Pins::open(&image, "anonymise_file_names").address("add_button", found);
        }
    }
}
