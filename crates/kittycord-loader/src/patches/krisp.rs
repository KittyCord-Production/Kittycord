// Our load-config patch breaks Discord.exe's Authenticode signature, which Krisp
// checks. wintrust memory-maps the file to hash it, so we map that view copy-on-
// write and restore the original flags in the copy: hash matches, file untouched.

use std::collections::HashSet;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

use crate::utils::hook::Hook;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    fn GetFinalPathNameByHandleW(h: *mut c_void, buf: *mut u16, len: u32, flags: u32) -> u32;
}

use super::repatch::load_config::{DependentFlags, FileOffset};
const PAGE_READONLY: u32 = 0x02;
const PAGE_WRITECOPY: u32 = 0x08;

type NtCreateSectionFn =
    unsafe extern "system" fn(*mut *mut c_void, u32, *mut c_void, *mut i64, u32, u32, *mut c_void) -> i32;
type NtMapViewFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *mut *mut c_void,
    usize,
    usize,
    *mut i64,
    *mut usize,
    u32,
    u32,
    u32,
) -> i32;

static CS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static MV_TRAMP: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicBool = AtomicBool::new(false);
static FLAGS_OFFSET: AtomicU64 = AtomicU64::new(0);
static ORIGINAL_FLAGS: AtomicU32 = AtomicU32::new(0);
static SECTIONS: RwLock<Option<HashSet<usize>>> = RwLock::new(None);
static EXE_NAME: OnceLock<String> = OnceLock::new();

// DependentLoadFlags file offset in Discord.exe and its value before our patch, or
// None if the file is not patched (signature intact, nothing to spoof).
fn original_flags() -> Option<(FileOffset, DependentFlags)> {
    let flags = super::repatch::load_config::load_flags(&std::env::current_exe().ok()?)?;
    flags
        .value
        .allows_app_dir()
        .then_some((flags.offset, flags.value.without_app_dir()))
}

fn is_discord_exe(handle: *mut c_void) -> bool {
    let mut buf = [0u16; 600];
    // SAFETY: a valid buffer; a failed query returns 0 and we treat as not-Discord.
    let n = unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if n == 0 || n as usize >= buf.len() {
        return false;
    }
    let path = OsString::from_wide(&buf[..n as usize]).to_string_lossy().to_lowercase();
    EXE_NAME.get().is_some_and(|name| path.ends_with(name.as_str()))
}

extern "system" fn create_section_detour(
    section_handle: *mut *mut c_void,
    access: u32,
    object_attributes: *mut c_void,
    maximum_size: *mut i64,
    protect: u32,
    allocation: u32,
    file: *mut c_void,
) -> i32 {
    // Only an upgraded read-only Discord.exe section is tagged, so the later write
    // can only land on a copy-on-write page, never read-only or file-backed shared.
    let upgrade =
        !DONE.load(Ordering::Relaxed) && protect & 0xFF == PAGE_READONLY && !file.is_null() && is_discord_exe(file);
    let protect = if upgrade {
        protect & !0xFF | PAGE_WRITECOPY
    } else {
        protect
    };
    let orig: NtCreateSectionFn = unsafe { std::mem::transmute(CS_TRAMP.load(Ordering::Acquire)) };
    let status = unsafe {
        orig(
            section_handle,
            access,
            object_attributes,
            maximum_size,
            protect,
            allocation,
            file,
        )
    };
    if status >= 0 && upgrade && !section_handle.is_null() {
        let section = unsafe { *section_handle } as usize;
        SECTIONS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashSet::new)
            .insert(section);
    }
    status
}

extern "system" fn map_view_detour(
    section: *mut c_void,
    process: *mut c_void,
    base: *mut *mut c_void,
    zero_bits: usize,
    commit: usize,
    section_offset: *mut i64,
    view_size: *mut usize,
    inherit: u32,
    allocation: u32,
    protect: u32,
) -> i32 {
    // Copy-on-write only the one view that will cover our byte; wintrust maps the
    // file in hundreds of chunks and upgrading them all makes the hash crawl.
    let off = FLAGS_OFFSET.load(Ordering::Relaxed);
    let start = if section_offset.is_null() {
        0
    } else {
        (unsafe { *section_offset }) as u64
    };
    let want = if view_size.is_null() {
        0
    } else {
        (unsafe { *view_size }) as u64
    };
    let covers = !DONE.load(Ordering::Relaxed)
        && protect & 0xFF == PAGE_READONLY
        && start <= off
        && (want == 0 || off + 2 <= start.saturating_add(want))
        && SECTIONS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|s| s.remove(&(section as usize)));
    let protect = if covers {
        protect & !0xFF | PAGE_WRITECOPY
    } else {
        protect
    };
    let orig: NtMapViewFn = unsafe { std::mem::transmute(MV_TRAMP.load(Ordering::Acquire)) };
    let status = unsafe {
        orig(
            section,
            process,
            base,
            zero_bits,
            commit,
            section_offset,
            view_size,
            inherit,
            allocation,
            protect,
        )
    };
    if status >= 0 && covers && !base.is_null() {
        let start = if section_offset.is_null() {
            0
        } else {
            (unsafe { *section_offset }) as u64
        };
        let size = if view_size.is_null() {
            0
        } else {
            (unsafe { *view_size }) as u64
        };
        if start <= off && off + 2 <= start.saturating_add(size) {
            let addr = unsafe { *base } as usize + (off - start) as usize;
            let original = DependentFlags(ORIGINAL_FLAGS.load(Ordering::Relaxed) as u16);
            // Verify the mapped bytes match the patched host flags before modifying copy-on-write memory.
            let current = unsafe { (addr as *const u16).read_unaligned() };
            if current == original.with_app_dir().0 {
                let bytes = original.0.to_le_bytes();
                // SAFETY: the view is copy-on-write, so this restores the original flags
                // in a private page copy; both bytes are inside the view.
                unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, 2) };
                DONE.store(true, Ordering::Relaxed);
            }
        }
    }
    status
}

pub fn install() -> String {
    let Some((off, orig)) = original_flags() else {
        return "krisp: host signature intact; spoof not needed".to_owned();
    };
    let Some(name) = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(format!("\\{}", exe.file_name()?.to_string_lossy().to_lowercase())))
    else {
        return "krisp: could not name the host exe".to_owned();
    };
    let _ = EXE_NAME.set(name);
    FLAGS_OFFSET.store(off.0, Ordering::Relaxed);
    ORIGINAL_FLAGS.store(u32::from(orig.0), Ordering::Relaxed);

    let nt: Vec<u16> = "ntdll.dll".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a null-terminated module name; ntdll is always loaded.
    let ntdll = unsafe { GetModuleHandleW(nt.as_ptr()) };
    if ntdll.is_null() {
        return "krisp: ntdll unavailable".to_owned();
    }
    // SAFETY: GetProcAddress for known ntdll exports.
    let create = unsafe { GetProcAddress(ntdll, c"NtCreateSection".as_ptr().cast()) as usize };
    let map = unsafe { GetProcAddress(ntdll, c"NtMapViewOfSection".as_ptr().cast()) as usize };
    if create == 0 || map == 0 {
        return "krisp: section calls not found".to_owned();
    }
    // SAFETY: both have relocatable syscall-stub prologues; detours match their ABI.
    match unsafe {
        Hook::install_all(&[
            (create, create_section_detour as *const () as usize, &CS_TRAMP),
            (map, map_view_detour as *const () as usize, &MV_TRAMP),
        ])
    } {
        Ok(()) => {
            format!(
                "krisp: section-hash spoof installed (flags {:#06x} at {:#x})",
                orig.0, off.0
            )
        }
        Err((idx, err)) => format!("krisp: hook {idx} failed: {err}"),
    }
}

const MEDIA_LIBRARY: &str = "discord_media_core.dll";
static ON_MEDIA_LIBRARY: OnceLock<fn(usize, usize) -> String> = OnceLock::new();

#[repr(C)]
struct UnicodeString {
    length: u16,
    _maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct LoadedDll {
    _flags: u32,
    _full_name: *const UnicodeString,
    base_name: *const UnicodeString,
    base: usize,
    size: u32,
}

type DllNotificationFn = unsafe extern "system" fn(u32, *const LoadedDll, *mut c_void);
type LdrRegisterDllNotificationFn =
    unsafe extern "system" fn(u32, DllNotificationFn, *mut c_void, *mut *mut c_void) -> i32;

unsafe extern "system" fn media_library_loaded(reason: u32, data: *const LoadedDll, _context: *mut c_void) {
    const LOADED: u32 = 1;
    let Some(on_load) = ON_MEDIA_LIBRARY.get().filter(|_| reason == LOADED && !data.is_null()) else {
        return;
    };
    // SAFETY: the loader passes a valid record whose name buffer holds `length` bytes.
    let (name, base, size) = unsafe {
        let data = &*data;
        let name = &*data.base_name;
        let units = std::slice::from_raw_parts(name.buffer, usize::from(name.length / 2));
        (OsString::from_wide(units), data.base, data.size as usize)
    };
    if name.to_string_lossy().eq_ignore_ascii_case(MEDIA_LIBRARY) {
        crate::log(&format!("BlockKrisp: {}", on_load(base, size)));
    }
}

// The media engine may load its library after startup, so `on_load` runs now or when it maps.
pub fn watch_media_library(on_load: fn(usize, usize) -> String) -> String {
    let name: Vec<u16> = MEDIA_LIBRARY.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a null-terminated module name.
    let module = unsafe { GetModuleHandleW(name.as_ptr()) } as usize;
    if module != 0 {
        // SAFETY: a loaded module's headers are mapped; SizeOfImage sits 0x50 past the PE signature.
        let size = unsafe {
            let pe = std::ptr::read_unaligned((module + 0x3c) as *const u32) as usize;
            std::ptr::read_unaligned((module + pe + 0x50) as *const u32) as usize
        };
        return on_load(module, size);
    }
    if ON_MEDIA_LIBRARY.set(on_load).is_err() {
        return format!("{MEDIA_LIBRARY} is already watched");
    }
    let nt: Vec<u16> = "ntdll.dll".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a null-terminated module name; ntdll is always loaded.
    let ntdll = unsafe { GetModuleHandleW(nt.as_ptr()) };
    if ntdll.is_null() {
        return "ntdll unavailable".to_owned();
    }
    // SAFETY: GetProcAddress for a known ntdll export.
    let register = unsafe { GetProcAddress(ntdll, c"LdrRegisterDllNotification".as_ptr().cast()) } as usize;
    if register == 0 {
        return "LdrRegisterDllNotification not found".to_owned();
    }
    // SAFETY: the export has this signature, the callback lives for the whole process.
    let register: LdrRegisterDllNotificationFn = unsafe { std::mem::transmute(register) };
    let mut cookie = std::ptr::null_mut();
    // SAFETY: valid callback and out pointer; the registration is never removed.
    let status = unsafe { register(0, media_library_loaded, std::ptr::null_mut(), &mut cookie) };
    if status < 0 {
        return format!("DLL notification refused ({status:#x})");
    }
    format!("waiting for {MEDIA_LIBRARY}")
}
