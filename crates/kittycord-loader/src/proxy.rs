// version.dll stand-in: installed as version.dll next to Discord.exe, we export
// every version.dll function and forward each to the real System32 version.dll.

use std::ffi::c_void;
use std::sync::OnceLock;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, len: u32) -> u32;
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
}

fn system_path() -> Option<Vec<u16>> {
    let mut dir = [0u16; 260];
    // SAFETY: the buffer holds `dir.len()` u16s.
    let len = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    (len != 0 && len < dir.len()).then(|| {
        dir[..len]
            .iter()
            .copied()
            .chain(r"\version.dll".encode_utf16())
            .chain(std::iter::once(0))
            .collect()
    })
}

fn real(name: &[u8]) -> *const c_void {
    static VER: OnceLock<usize> = OnceLock::new();
    let module = *VER.get_or_init(|| {
        // SAFETY: a null-terminated path to the real version.dll.
        system_path().map_or(0, |path| unsafe { LoadLibraryW(path.as_ptr()) as usize })
    });
    if module == 0 {
        return std::ptr::null();
    }
    // SAFETY: the module is loaded and name is null-terminated.
    unsafe { GetProcAddress(module as *mut c_void, name.as_ptr()) }
}

macro_rules! forward {
    ($name:ident ( $($arg:ident : $ty:ty),* $(,)? ) -> $ret:ty) => {
        #[unsafe(no_mangle)]
        pub extern "system" fn $name($($arg: $ty),*) -> $ret {
            // SAFETY: a null pointer becomes None, anything else is the real export with this exact ABI.
            let f: Option<extern "system" fn($($ty),*) -> $ret> =
                unsafe { std::mem::transmute(real(concat!(stringify!($name), "\0").as_bytes())) };
            f.map_or(0, |f| f($($arg),*))
        }
    };
}

forward!(GetFileVersionInfoA(a: *const u8, b: u32, c: u32, d: *mut c_void) -> i32);
forward!(GetFileVersionInfoByHandle(a: u32, b: *mut c_void, c: *mut *mut c_void, d: *mut u32) -> i32);
forward!(GetFileVersionInfoExA(a: u32, b: *const u8, c: u32, d: u32, e: *mut c_void) -> i32);
forward!(GetFileVersionInfoExW(a: u32, b: *const u16, c: u32, d: u32, e: *mut c_void) -> i32);
forward!(GetFileVersionInfoSizeA(a: *const u8, b: *mut u32) -> u32);
forward!(GetFileVersionInfoSizeExA(a: u32, b: *const u8, c: *mut u32) -> u32);
forward!(GetFileVersionInfoSizeExW(a: u32, b: *const u16, c: *mut u32) -> u32);
forward!(GetFileVersionInfoSizeW(a: *const u16, b: *mut u32) -> u32);
forward!(GetFileVersionInfoW(a: *const u16, b: u32, c: u32, d: *mut c_void) -> i32);
forward!(
    VerFindFileA(
        a: u32,
        b: *const u8,
        c: *const u8,
        d: *const u8,
        e: *mut u8,
        f: *mut u32,
        g: *mut u8,
        h: *mut u32,
    ) -> u32
);
forward!(
    VerFindFileW(
        a: u32,
        b: *const u16,
        c: *const u16,
        d: *const u16,
        e: *mut u16,
        f: *mut u32,
        g: *mut u16,
        h: *mut u32,
    ) -> u32
);
forward!(
    VerInstallFileA(
        a: u32,
        b: *const u8,
        c: *const u8,
        d: *const u8,
        e: *const u8,
        f: *const u8,
        g: *mut u8,
        h: *mut u32,
    ) -> u32
);
forward!(
    VerInstallFileW(
        a: u32,
        b: *const u16,
        c: *const u16,
        d: *const u16,
        e: *const u16,
        f: *const u16,
        g: *mut u16,
        h: *mut u32,
    ) -> u32
);
forward!(VerLanguageNameA(a: u32, b: *mut u8, c: u32) -> u32);
forward!(VerLanguageNameW(a: u32, b: *mut u16, c: u32) -> u32);
forward!(VerQueryValueA(a: *const c_void, b: *const u8, c: *mut *mut c_void, d: *mut u32) -> i32);
forward!(VerQueryValueW(a: *const c_void, b: *const u16, c: *mut *mut c_void, d: *mut u32) -> i32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_dll_is_found_in_the_system_directory() {
        let path = String::from_utf16(&system_path().unwrap()).unwrap();
        assert!(path.ends_with("\\version.dll\0"));
        assert!(std::path::Path::new(path.trim_end_matches('\0')).is_file());
        assert!(!real(b"GetFileVersionInfoSizeW\0").is_null());
    }

    forward!(EquicordTestNoSuchExport(a: u32) -> u32);

    #[test]
    fn a_forward_to_a_missing_export_fails_instead_of_calling_it() {
        assert!(real(b"EquicordTestNoSuchExport\0").is_null());
        assert_eq!(EquicordTestNoSuchExport(7), 0);
    }
}
