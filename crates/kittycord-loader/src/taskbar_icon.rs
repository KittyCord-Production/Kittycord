//! Sets the window icon and the grouped Windows taskbar icon for Phoenix.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::patches::repatch::load_config::{BRANDING_ICON, BRANDING_NAME, BRANDING_RECORD};

type Handle = *mut c_void;
type Event = extern "system" fn(Handle, u32, Handle, i32, i32, u32, u32);

const SHOW: u32 = 0x8002;
const SET_ICON: u32 = 0x0080;
// The original browser icon from Equicord, converted to a multi-size Windows icon.
const ICON: &[u8] = include_bytes!("assets/kittycord.ico");
static HANDLES: OnceLock<[usize; 2]> = OnceLock::new();
static SHELL: OnceLock<ShellIdentity> = OnceLock::new();
static SHELL_FAILURE: AtomicBool = AtomicBool::new(false);

struct ShellIdentity {
    icon: Vec<u16>,
    command: Vec<u16>,
    label: Vec<u16>,
    app_id: Vec<u16>,
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

#[repr(C)]
struct PropertyKey {
    format: Guid,
    id: u32,
}

#[repr(C)]
struct PropertyValue {
    kind: u16,
    reserved: [u16; 3],
    value: [usize; 2],
}

#[repr(C)]
struct PropertyStore {
    vtable: *const StoreMethods,
}

#[repr(C)]
struct StoreMethods {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut PropertyStore) -> u32,
    get_count: usize,
    get_at: usize,
    get_value: usize,
    set_value: unsafe extern "system" fn(*mut PropertyStore, &PropertyKey, &PropertyValue) -> i32,
}

const PROPERTY_STORE: Guid = Guid(
    0x886d8eeb,
    0x8cf2,
    0x4446,
    [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99],
);
const APP_USER_MODEL: Guid = Guid(
    0x9f4c2855,
    0x9f79,
    0x4b39,
    [0xa8, 0xd0, 0xe1, 0xd4, 0x2d, 0xe1, 0xd5, 0xf3],
);

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetPropertyStoreForWindow(window: Handle, iid: &Guid, store: *mut *mut PropertyStore) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

impl ShellIdentity {
    fn prepare(exe: &Path) -> std::io::Result<Self> {
        let custom = exe.with_file_name(BRANDING_ICON);
        let icon = if custom.is_file() {
            custom
        } else {
            crate::home().join("kittycord-taskbar.ico")
        };
        if icon.file_name() != Some(BRANDING_ICON.as_ref()) && std::fs::read(&icon).as_deref().ok() != Some(ICON) {
            if let Some(directory) = icon.parent() {
                std::fs::create_dir_all(directory)?;
            }
            let staged = icon.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&staged, ICON)?;
            std::fs::rename(staged, &icon)?;
        }
        let mut icon_location: Vec<_> = icon.as_os_str().encode_wide().collect();
        icon_location.extend([b',' as u16, b'0' as u16, 0]);
        let mut command = vec![b'"' as u16];
        command.extend(exe.as_os_str().encode_wide());
        command.extend([b'"' as u16, 0]);
        Ok(Self {
            icon: icon_location,
            command,
            label: std::fs::read_to_string(exe.with_file_name(BRANDING_NAME))
                .as_deref()
                .unwrap_or("Kittycord")
                .encode_utf16()
                .chain([0])
                .collect(),
            app_id: "Kittycord.Phoenix".encode_utf16().chain([0]).collect(),
        })
    }

    fn apply(&self, window: Handle) -> Result<(), i32> {
        let mut store = std::ptr::null_mut();
        // SAFETY: the window came from Windows enumeration and the IID is that of IPropertyStore.
        let opened = unsafe { SHGetPropertyStoreForWindow(window, &PROPERTY_STORE, &mut store) };
        if opened < 0 || store.is_null() {
            return Err(opened);
        }
        // SAFETY: the successful call returned a live COM interface, which this function releases.
        let methods = unsafe { &*(*store).vtable };
        let result = [(2, &self.command), (3, &self.icon), (4, &self.label), (5, &self.app_id)]
            .into_iter()
            .try_for_each(|(id, text)| {
                let key = PropertyKey {
                    format: APP_USER_MODEL,
                    id,
                };
                let value = PropertyValue {
                    kind: 31,
                    reserved: [0; 3],
                    value: [text.as_ptr() as usize, 0],
                };
                // SAFETY: VT_LPWSTR borrows a nul-terminated string for this SetValue call.
                let status = unsafe { (methods.set_value)(store, &key, &value) };
                if status < 0 { Err(status) } else { Ok(()) }
            });
        // SAFETY: SHGetPropertyStoreForWindow gave this function one reference.
        unsafe { (methods.release)(store) };
        result
    }
}

#[repr(C)]
struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateIconFromResourceEx(
        data: *const u8,
        len: u32,
        icon: i32,
        version: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Handle;
    fn DestroyIcon(icon: Handle) -> i32;
    fn EnumWindows(callback: extern "system" fn(Handle, isize) -> i32, data: isize) -> i32;
    fn GetWindowThreadProcessId(window: Handle, process: *mut u32) -> u32;
    fn GetWindow(window: Handle, relation: u32) -> Handle;
    fn GetWindowLongPtrW(window: Handle, index: i32) -> isize;
    fn IsWindowVisible(window: Handle) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn SetWinEventHook(
        first: u32,
        last: u32,
        module: Handle,
        event: Event,
        process: u32,
        thread: u32,
        flags: u32,
    ) -> Handle;
    fn UnhookWinEvent(hook: Handle) -> i32;
    fn GetMessageW(message: *mut Message, window: Handle, first: u32, last: u32) -> i32;
}

fn icon_image(icon: &[u8], size: u8) -> Option<&[u8]> {
    let count = u16::from_le_bytes(icon.get(4..6)?.try_into().ok()?) as usize;
    let entry = icon
        .get(6..6 + count * 16)?
        .as_chunks::<16>()
        .0
        .iter()
        .find(|entry| entry[0] == size)?;
    let len = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
    let start = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
    icon.get(start..start.checked_add(len)?)
}

extern "system" fn apply(window: Handle, _: isize) -> i32 {
    let Some(icons) = HANDLES.get() else { return 1 };
    let mut process = 0;
    // SAFETY: these APIs query the live HWND passed by Windows. WM_SETICON borrows the process-lifetime handles.
    unsafe {
        GetWindowThreadProcessId(window, &mut process);
        if process != std::process::id() || IsWindowVisible(window) == 0 {
            return 1;
        }
        let style = GetWindowLongPtrW(window, -20);
        if style & 0x80 != 0 || (style & 0x40000 == 0 && !GetWindow(window, 4).is_null()) {
            return 1;
        }
        for (size, &icon) in icons.iter().enumerate() {
            PostMessageW(window, SET_ICON, size, icon as isize);
        }
    }
    if let Some(shell) = SHELL.get()
        && let Err(status) = shell.apply(window)
        && !SHELL_FAILURE.swap(true, Ordering::Relaxed)
    {
        crate::log(&format!(
            "taskbar icon: could not set the grouped tile properties ({status:#x})"
        ));
    }
    1
}

extern "system" fn shown(_: Handle, _: u32, window: Handle, object: i32, child: i32, _: u32, _: u32) {
    if object == 0 && child == 0 && !window.is_null() {
        apply(window, 0);
    }
}

pub(crate) fn start() {
    let Ok(exe) = std::env::current_exe() else { return };
    if !exe.with_file_name(BRANDING_RECORD).is_file() {
        return;
    }
    std::thread::spawn(move || {
        let custom = std::fs::read(exe.with_file_name(BRANDING_ICON)).ok();
        let create = |size| {
            let image = icon_image(custom.as_deref().unwrap_or(ICON), size)?;
            // SAFETY: the selected ICO entry is one complete icon image and remains valid during the call.
            let icon = unsafe {
                CreateIconFromResourceEx(
                    image.as_ptr(),
                    image.len() as u32,
                    1,
                    0x0003_0000,
                    size.into(),
                    size.into(),
                    0,
                )
            };
            (!icon.is_null()).then_some(icon)
        };
        let Some(small) = create(16) else {
            crate::log("taskbar icon: small icon could not be loaded");
            return;
        };
        let Some(big) = create(48) else {
            // SAFETY: the small icon was allocated above and has not been sent to any window.
            unsafe { DestroyIcon(small) };
            crate::log("taskbar icon: large icon could not be loaded");
            return;
        };
        // SAFETY: Windows delivers out-of-context window events on this thread while its message pump runs.
        let hook = unsafe { SetWinEventHook(SHOW, SHOW, std::ptr::null_mut(), shown, std::process::id(), 0, 0) };
        if hook.is_null() {
            // SAFETY: neither newly created icon has been sent to a window.
            unsafe {
                DestroyIcon(small);
                DestroyIcon(big);
            }
            crate::log("taskbar icon: window visibility hook could not be registered");
            return;
        }
        if HANDLES.set([small as usize, big as usize]).is_err() {
            // SAFETY: the hook and icon handles belong to this invocation and are unused.
            unsafe {
                UnhookWinEvent(hook);
                DestroyIcon(small);
                DestroyIcon(big);
            }
            return;
        }
        // SAFETY: this dedicated event thread owns the apartment and the message pump below.
        let apartment = unsafe { CoInitializeEx(std::ptr::null_mut(), 2) };
        if apartment >= 0 {
            match ShellIdentity::prepare(&exe) {
                Ok(shell) => {
                    SHELL.set(shell).ok();
                }
                Err(error) => crate::log(&format!("taskbar icon: could not prepare the shell icon: {error}")),
            }
        } else {
            crate::log(&format!(
                "taskbar icon: could not initialize the shell apartment ({apartment:#x})"
            ));
        }
        // SAFETY: EnumWindows invokes apply with application HWNDs. GetMessageW writes a Win32 MSG.
        unsafe {
            EnumWindows(apply, 0);
            let mut message = std::mem::MaybeUninit::uninit();
            while GetMessageW(message.as_mut_ptr(), std::ptr::null_mut(), 0, 0) > 0 {}
            UnhookWinEvent(hook);
            if apartment >= 0 {
                CoUninitialize();
            }
        }
    });
}
