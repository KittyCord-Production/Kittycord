use std::{
   ffi::c_void,
   path::{
      Path,
      PathBuf,
   },
   ptr,
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
      atomic::{
         AtomicU32,
         Ordering,
      },
   },
   thread,
};

use crate::{
   Autostart,
   DesktopHost,
   Error,
   Pick,
   TrayAction,
};

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;
const SW_SHOWNORMAL: i32 = 1;

const WM_NULL: u32 = 0x0000;
const WM_DESTROY: u32 = 0x0002;
const WM_COMMAND: u32 = 0x0111;
const WM_USER: u32 = 0x0400;
const WM_TRAY: u32 = WM_USER + 1;
const WM_LBUTTONUP: usize = 0x0202;
const WM_LBUTTONDBLCLK: usize = 0x0203;
const WM_RBUTTONUP: usize = 0x0205;
const NIN_BALLOONUSERCLICK: usize = 0x0405;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_MODIFY: u32 = 0x0000_0001;
const NIM_DELETE: u32 = 0x0000_0002;
const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;
const NIF_INFO: u32 = 0x0000_0010;
const NIIF_USER: u32 = 0x0000_0004;

const MF_STRING: u32 = 0x0000_0000;
const MF_SEPARATOR: u32 = 0x0000_0800;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_NONOTIFY: u32 = 0x0080;
const TPM_RETURNCMD: u32 = 0x0100;

const ID_OPEN_DEVTOOLS: usize = 1006;
const ID_RELOAD_ALL: usize = 1002;
const ID_CHECK_UPDATES: usize = 1003;
const ID_COPY_URL: usize = 1004;
const ID_OPEN_PLUGINS: usize = 1005;
const ID_SAFE_RESTART: usize = 1007;

const IDI_APPLICATION: usize = 32512;
const TRAY_UID: u32 = 0x5342_5244; // "SBRD"
const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;

static TRAY: Mutex<Tray> = Mutex::new(Tray::Idle(Vec::new()));
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

/// Balloons wait in `Idle` and `Starting` until the icon is up. The handles
/// are kept as addresses so the state is `Send`.
enum Tray {
   Idle(Vec<(String, String)>),
   Starting(Vec<(String, String)>),
   Ready { hwnd: usize, icon: usize },
   Gone,
}

fn tray() -> MutexGuard<'static, Tray> {
   TRAY.lock().unwrap_or_else(PoisonError::into_inner)
}

#[repr(C)]
struct WndClassExW {
   cb_size:    u32,
   style:      u32,
   wnd_proc:   unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
   cls_extra:  i32,
   wnd_extra:  i32,
   instance:   *mut c_void,
   icon:       *mut c_void,
   cursor:     *mut c_void,
   background: *mut c_void,
   menu_name:  *const u16,
   class_name: *const u16,
   icon_sm:    *mut c_void,
}

#[repr(C)]
struct Point {
   x: i32,
   y: i32,
}

#[repr(C)]
struct Msg {
   hwnd:    *mut c_void,
   message: u32,
   wparam:  usize,
   lparam:  isize,
   time:    u32,
   pt:      Point,
}

#[repr(C)]
struct NotifyIconDataW {
   cb_size:              u32,
   hwnd:                 *mut c_void,
   u_id:                 u32,
   u_flags:              u32,
   u_callback_message:   u32,
   h_icon:               *mut c_void,
   sz_tip:               [u16; 128],
   dw_state:             u32,
   dw_state_mask:        u32,
   sz_info:              [u16; 256],
   u_timeout_or_version: u32,
   sz_info_title:        [u16; 64],
   dw_info_flags:        u32,
   guid_item:            [u8; 16],
   h_balloon_icon:       *mut c_void,
}

#[repr(C)]
#[expect(clippy::struct_field_names, reason = "Win32's BITMAPINFOHEADER names")]
struct BitmapInfoHeader {
   bi_size:          u32,
   bi_width:         i32,
   bi_height:        i32,
   bi_planes:        u16,
   bi_bit_count:     u16,
   bi_compression:   u32,
   bi_size_image:    u32,
   bi_x_pels:        i32,
   bi_y_pels:        i32,
   bi_clr_used:      u32,
   bi_clr_important: u32,
}

#[repr(C)]
struct IconInfo {
   f_icon:    i32,
   x_hotspot: u32,
   y_hotspot: u32,
   hbm_mask:  *mut c_void,
   hbm_color: *mut c_void,
}

#[link(name = "user32")]
unsafe extern "system" {
   fn OpenClipboard(hwnd: *mut c_void) -> i32;
   fn CloseClipboard() -> i32;
   fn EmptyClipboard() -> i32;
   fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
   fn RegisterClassExW(cls: *const WndClassExW) -> u16;
   fn RegisterWindowMessageW(name: *const u16) -> u32;
   fn CreateWindowExW(
      ex_style: u32,
      class_name: *const u16,
      window_name: *const u16,
      style: u32,
      x: i32,
      y: i32,
      width: i32,
      height: i32,
      parent: *mut c_void,
      menu: *mut c_void,
      instance: *mut c_void,
      param: *mut c_void,
   ) -> *mut c_void;
   fn DestroyWindow(hwnd: *mut c_void) -> i32;
   fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
   fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
   fn TranslateMessage(msg: *const Msg) -> i32;
   fn DispatchMessageW(msg: *const Msg) -> isize;
   fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
   fn LoadIconW(instance: *mut c_void, name: *const u16) -> *mut c_void;
   fn CreateIconIndirect(info: *mut IconInfo) -> *mut c_void;
   fn CopyIcon(icon: *mut c_void) -> *mut c_void;
   fn DestroyIcon(icon: *mut c_void) -> i32;
   fn CreatePopupMenu() -> *mut c_void;
   fn AppendMenuW(menu: *mut c_void, flags: u32, id: usize, item: *const u16) -> i32;
   fn SetMenuDefaultItem(menu: *mut c_void, item: u32, by_pos: u32) -> i32;
   fn TrackPopupMenu(
      menu: *mut c_void,
      flags: u32,
      x: i32,
      y: i32,
      reserved: i32,
      hwnd: *mut c_void,
      rect: *const c_void,
   ) -> i32;
   fn DestroyMenu(menu: *mut c_void) -> i32;
   fn GetCursorPos(pt: *mut Point) -> i32;
   fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
   fn PostQuitMessage(code: i32);
   fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
   fn CreateDIBSection(
      hdc: *mut c_void,
      bmi: *const BitmapInfoHeader,
      usage: u32,
      bits: *mut *mut c_void,
      section: *mut c_void,
      offset: u32,
   ) -> *mut c_void;
   fn CreateBitmap(
      width: i32,
      height: i32,
      planes: u32,
      bit_count: u32,
      bits: *const c_void,
   ) -> *mut c_void;
   fn DeleteObject(obj: *mut c_void) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
   fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
   fn GlobalLock(mem: *mut c_void) -> *mut c_void;
   fn GlobalUnlock(mem: *mut c_void) -> i32;
   fn GlobalFree(mem: *mut c_void) -> *mut c_void;
   fn GetModuleHandleW(name: *const u16) -> *mut c_void;
   fn GetCurrentProcessId() -> u32;
   fn CreateEventW(
      attributes: *const c_void,
      manual_reset: i32,
      initial_state: i32,
      name: *const u16,
   ) -> *mut c_void;
   fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
}

#[link(name = "shell32")]
unsafe extern "system" {
   fn ShellExecuteW(
      hwnd: *mut c_void,
      operation: *const u16,
      file: *const u16,
      parameters: *const u16,
      directory: *const u16,
      show_cmd: i32,
   ) -> isize;
   fn Shell_NotifyIconW(message: u32, data: *mut NotifyIconDataW) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
   fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
   fn CoUninitialize();
}

#[repr(C)]
struct OpenFileNameW {
   l_struct_size:       u32,
   hwnd_owner:          *mut c_void,
   h_instance:          *mut c_void,
   lpstr_filter:        *const u16,
   lpstr_custom_filter: *mut u16,
   n_max_cust_filter:   u32,
   n_filter_index:      u32,
   lpstr_file:          *mut u16,
   n_max_file:          u32,
   lpstr_file_title:    *mut u16,
   n_max_file_title:    u32,
   lpstr_initial_dir:   *const u16,
   lpstr_title:         *const u16,
   flags:               u32,
   n_file_offset:       u16,
   n_file_extension:    u16,
   lpstr_def_ext:       *const u16,
   l_cust_data:         isize,
   lpfn_hook:           *const c_void,
   lp_template_name:    *const u16,
   pv_reserved:         *mut c_void,
   dw_reserved:         u32,
   flags_ex:            u32,
}

#[link(name = "comdlg32")]
unsafe extern "system" {
   fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
}

const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_EXPLORER: u32 = 0x0008_0000;

fn wide(text: &str) -> Vec<u16> {
   text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill_wide<const N: usize>(dst: &mut [u16; N], text: &str) {
   dst.fill(0);
   let room = N.saturating_sub(1);
   let mut len = 0;
   for unit in text.encode_utf16() {
      if len == room {
         break;
      }
      dst[len] = unit;
      len += 1;
   }
   // A cut between the halves of a surrogate pair leaves a lone high
   // surrogate, which Win32 reads as a broken character. Drop it instead.
   if len > 0 && (0xD800..0xDC00).contains(&dst[len - 1]) {
      dst[len - 1] = 0;
   }
}

fn os_err(context: &str) -> Error {
   Error::Platform {
      message: format!("{context}: {}", std::io::Error::last_os_error()),
   }
}

/// A copy of the shared `IDI_APPLICATION` icon, since the tray passes its
/// icon to `DestroyIcon` and a shared icon must never reach it.
unsafe fn fallback_icon() -> *mut c_void {
   // SAFETY: `IDI_APPLICATION` is a system icon that lives for the process.
   unsafe { CopyIcon(LoadIconW(ptr::null_mut(), IDI_APPLICATION as *const u16)) }
}

/// Builds a crisp 32×32 ARGB Sunbird amber emblem icon for the system tray.
unsafe fn create_sunbird_icon() -> *mut c_void {
   const SIZE: i32 = 32;
   #[expect(
      clippy::cast_possible_truncation,
      reason = "BITMAPINFOHEADER is 40 bytes"
   )]
   let bmi = BitmapInfoHeader {
      bi_size:          size_of::<BitmapInfoHeader>() as u32,
      bi_width:         SIZE,
      bi_height:        -SIZE, // top-down DIB
      bi_planes:        1,
      bi_bit_count:     32,
      bi_compression:   BI_RGB,
      bi_size_image:    0,
      bi_x_pels:        0,
      bi_y_pels:        0,
      bi_clr_used:      0,
      bi_clr_important: 0,
   };
   let mut bits: *mut c_void = ptr::null_mut();
   // SAFETY: Win32 GDI DIB creation and icon assembly; temporary bitmaps are
   // deleted.
   unsafe {
      let color = CreateDIBSection(
         ptr::null_mut(),
         &raw const bmi,
         DIB_RGB_COLORS,
         &raw mut bits,
         ptr::null_mut(),
         0,
      );
      if color.is_null() || bits.is_null() {
         return fallback_icon();
      }
      let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (SIZE * SIZE) as usize);
      for y in 0..SIZE {
         for x in 0..SIZE {
            let dx = f32::from(i16::try_from(x).unwrap_or(0)) - 15.5;
            let dy = f32::from(i16::try_from(y).unwrap_or(0)) - 15.5;
            let dist = dx.hypot(dy);
            // Outer dark charcoal ring, rich amber sun body, bright gold core.
            let pixel = if dist <= 5.5 {
               0xFFFF_F3B0 // warm bright core (BGRA: 0xAARRGGBB in little-endian u32)
            } else if dist <= 12.5 {
               0xFFF5_9E0B // Sunbird amber
            } else if dist <= 14.5 {
               0xFF1E_1F22 // dark Discord surface border
            } else {
               0x0000_0000 // transparent
            };
            #[expect(clippy::cast_sign_loss, reason = "x and y are in 0..SIZE")]
            let index = (y * SIZE + x) as usize;
            pixels[index] = pixel;
         }
      }
      let mask_bytes = [0u8; (SIZE * SIZE / 8) as usize];
      let mask = CreateBitmap(SIZE, SIZE, 1, 1, mask_bytes.as_ptr().cast());
      let mut info = IconInfo {
         f_icon:    1,
         x_hotspot: 0,
         y_hotspot: 0,
         hbm_mask:  mask,
         hbm_color: color,
      };
      let icon = CreateIconIndirect(&raw mut info);
      DeleteObject(color);
      if !mask.is_null() {
         DeleteObject(mask);
      }
      if icon.is_null() { fallback_icon() } else { icon }
   }
}

fn tray_uid() -> u32 {
   // SAFETY: GetCurrentProcessId has no preconditions.
   TRAY_UID ^ unsafe { GetCurrentProcessId() }
}

fn empty_nid(hwnd: *mut c_void) -> NotifyIconDataW {
   #[expect(
      clippy::cast_possible_truncation,
      reason = "NOTIFYICONDATAW is 976 bytes"
   )]
   let cb_size = size_of::<NotifyIconDataW>() as u32;
   NotifyIconDataW {
      cb_size,
      hwnd,
      u_id: tray_uid(),
      u_flags: 0,
      u_callback_message: WM_TRAY,
      h_icon: ptr::null_mut(),
      sz_tip: [0; 128],
      dw_state: 0,
      dw_state_mask: 0,
      sz_info: [0; 256],
      u_timeout_or_version: 5000,
      sz_info_title: [0; 64],
      dw_info_flags: 0,
      guid_item: [0; 16],
      h_balloon_icon: ptr::null_mut(),
   }
}

unsafe fn add_tray_icon(hwnd: *mut c_void, icon: *mut c_void) -> bool {
   let mut nid = empty_nid(hwnd);
   nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
   nid.h_icon = icon;
   fill_wide(&mut nid.sz_tip, "Kittycord — Click for DevTools");
   // SAFETY: `hwnd` and `icon` are live Win32 handles on the tray thread.
   unsafe { Shell_NotifyIconW(NIM_ADD, &raw mut nid) != 0 }
}

fn start_tray() {
   crate::webview::start_window_hook();
   {
      let mut state = tray();
      let Tray::Idle(pending) = &mut *state else {
         return;
      };
      *state = Tray::Starting(std::mem::take(pending));
   }
   let _ = thread::Builder::new()
      .name("sunbird-tray".to_owned())
      .spawn(run_tray_loop);
}

fn run_tray_loop() {
   let class_name = wide("SunbirdTrayWindow");
   let title = wide("Kittycord");
   let taskbar_msg_name = wide("TaskbarCreated");
   // SAFETY: Win32 hidden message window, hotkey, and tray registration on
   // dedicated thread.
   unsafe {
      let taskbar_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());
      TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Release);

      let instance = GetModuleHandleW(ptr::null());
      #[expect(clippy::cast_possible_truncation, reason = "WNDCLASSEXW is 80 bytes")]
      let cb_size = size_of::<WndClassExW>() as u32;
      let cls = WndClassExW {
         cb_size,
         style: 0,
         wnd_proc: tray_wnd_proc,
         cls_extra: 0,
         wnd_extra: 0,
         instance,
         icon: ptr::null_mut(),
         cursor: ptr::null_mut(),
         background: ptr::null_mut(),
         menu_name: ptr::null(),
         class_name: class_name.as_ptr(),
         icon_sm: ptr::null_mut(),
      };
      if RegisterClassExW(&raw const cls) == 0 {
         log::debug!("tray: RegisterClassExW returned 0 (may already exist)");
      }

      let hwnd = CreateWindowExW(
         0,
         class_name.as_ptr(),
         title.as_ptr(),
         0,
         0,
         0,
         0,
         0,
         ptr::null_mut(),
         ptr::null_mut(),
         instance,
         ptr::null_mut(),
      );
      if hwnd.is_null() {
         log::warn!(
            "tray: CreateWindowExW failed: {}",
            std::io::Error::last_os_error()
         );
         *tray() = Tray::Gone;
         return;
      }

      let icon = create_sunbird_icon();
      if icon.is_null() {
         log::warn!("tray: could not create or copy a system icon");
         *tray() = Tray::Gone;
         DestroyWindow(hwnd);
         return;
      }
      if !add_tray_icon(hwnd, icon) {
         log::warn!("tray: Shell_NotifyIconW(NIM_ADD) failed");
         *tray() = Tray::Gone;
         DestroyWindow(hwnd);
         DestroyIcon(icon);
         return;
      }

      // Flush any startup notifications queued before the tray HWND was ready.
      let before = std::mem::replace(&mut *tray(), Tray::Ready {
         hwnd: hwnd as usize,
         icon: icon as usize,
      });
      let pending = match before {
         Tray::Idle(pending) | Tray::Starting(pending) => pending,
         Tray::Ready { .. } | Tray::Gone => Vec::new(),
      };
      for (t, b) in pending {
         send_balloon(hwnd, icon, &t, &b);
      }

      let mut msg = Msg {
         hwnd:    ptr::null_mut(),
         message: 0,
         wparam:  0,
         lparam:  0,
         time:    0,
         pt:      Point { x: 0, y: 0 },
      };
      while GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) > 0 {
         TranslateMessage(&raw const msg);
         DispatchMessageW(&raw const msg);
      }

      *tray() = Tray::Gone;
      let mut del = empty_nid(hwnd);
      Shell_NotifyIconW(NIM_DELETE, &raw mut del);
      DestroyIcon(icon);
   }
}

fn send_balloon(hwnd: *mut c_void, icon: *mut c_void, title: &str, body: &str) {
   let mut nid = empty_nid(hwnd);
   nid.u_flags = NIF_INFO;
   nid.dw_info_flags = NIIF_USER;
   nid.h_balloon_icon = icon;
   fill_wide(&mut nid.sz_info_title, title);
   fill_wide(&mut nid.sz_info, body);
   // SAFETY: `hwnd` is a live tray window registered via NIM_ADD.
   unsafe {
      Shell_NotifyIconW(NIM_MODIFY, &raw mut nid);
   }
}

fn balloon(title: &str, body: &str) {
   let mut state = tray();
   let (hwnd, icon) = match &mut *state {
      Tray::Idle(pending) | Tray::Starting(pending) => {
         if pending.len() < 8 {
            pending.push((title.to_owned(), body.to_owned()));
         }
         return;
      },
      Tray::Ready { hwnd, icon } => (*hwnd, *icon),
      Tray::Gone => return,
   };
   drop(state);
   send_balloon(hwnd as *mut c_void, icon as *mut c_void, title, body);
}

fn run_menu_action(cmd: usize) {
   let action = match cmd {
      ID_OPEN_DEVTOOLS => TrayAction::OpenDevtools,
      ID_RELOAD_ALL => TrayAction::ReloadAll,
      ID_CHECK_UPDATES => TrayAction::CheckUpdates,
      ID_COPY_URL => TrayAction::CopyUrl,
      ID_OPEN_PLUGINS => TrayAction::OpenPlugins,
      ID_SAFE_RESTART => TrayAction::SafeRestart,
      _ => return,
   };
   action.run();
}

unsafe extern "system" fn tray_wnd_proc(
   hwnd: *mut c_void,
   msg: u32,
   wparam: usize,
   lparam: isize,
) -> isize {
   let taskbar_msg = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
   if taskbar_msg != 0 && msg == taskbar_msg {
      let icon = match *tray() {
         Tray::Ready { icon, .. } => icon as *mut c_void,
         Tray::Idle(_) | Tray::Starting(_) | Tray::Gone => return 0,
      };
      // SAFETY: re-registering tray icon after explorer.exe restart.
      unsafe { add_tray_icon(hwnd, icon) };
      return 0;
   }

   match msg {
      WM_TRAY => {
         #[expect(
            clippy::cast_sign_loss,
            reason = "Win32 tray event code sits in low bits of lparam"
         )]
         let event = (lparam as usize) & 0xFFFF;
         match event {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_BALLOONUSERCLICK => crate::open_devtools(),
            WM_RBUTTONUP => {
               // SAFETY: Win32 popup menu owned and destroyed in this scope.
               unsafe {
                  let menu = CreatePopupMenu();
                  if !menu.is_null() {
                     let devtools_lbl = wide("Open DevTools\tCtrl+Shift+X");
                     let reload_lbl = wide("Reload All Plugins");
                     let update_lbl = wide("Check for Updates");
                     let copy_lbl = wide("Copy DevTools URL");
                     let folder_lbl = wide("Open Plugins Folder");
                     let safe_lbl = wide("Restart Without Plugins");

                     AppendMenuW(menu, MF_STRING, ID_OPEN_DEVTOOLS, devtools_lbl.as_ptr());
                     AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                     AppendMenuW(menu, MF_STRING, ID_RELOAD_ALL, reload_lbl.as_ptr());
                     AppendMenuW(menu, MF_STRING, ID_CHECK_UPDATES, update_lbl.as_ptr());
                     AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                     AppendMenuW(menu, MF_STRING, ID_COPY_URL, copy_lbl.as_ptr());
                     AppendMenuW(menu, MF_STRING, ID_OPEN_PLUGINS, folder_lbl.as_ptr());
                     AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                     AppendMenuW(menu, MF_STRING, ID_SAFE_RESTART, safe_lbl.as_ptr());
                     SetMenuDefaultItem(menu, 0, 1);

                     let mut pt = Point { x: 0, y: 0 };
                     GetCursorPos(&raw mut pt);
                     SetForegroundWindow(hwnd);
                     let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        ptr::null(),
                     );
                     // Required per MSDN KB135788 so clicking outside dismisses the menu cleanly.
                     PostMessageW(hwnd, WM_NULL, 0, 0);
                     DestroyMenu(menu);
                     #[expect(clippy::cast_sign_loss, reason = "menu command ids are positive")]
                     if cmd > 0 {
                        run_menu_action(cmd as usize);
                     }
                  }
               }
            },
            _ => {},
         }
         0
      },
      WM_COMMAND => {
         run_menu_action(wparam & 0xFFFF);
         0
      },
      WM_DESTROY => {
         // SAFETY: standard Win32 WM_DESTROY handler.
         unsafe { PostQuitMessage(0) };
         0
      },
      _ => {
         // SAFETY: delegate unhandled messages to DefWindowProcW.
         unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
      },
   }
}

fn copy(text: &str) -> Result<(), Error> {
   let units = wide(text);
   let bytes = units.len() * size_of::<u16>();

   // SAFETY: Win32 clipboard APIs with checked return values; memory is freed
   // on any error before SetClipboardData takes ownership.
   unsafe {
      if OpenClipboard(ptr::null_mut()) == 0 {
         return Err(os_err("OpenClipboard"));
      }
      if EmptyClipboard() == 0 {
         let err = os_err("EmptyClipboard");
         CloseClipboard();
         return Err(err);
      }
      let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
      if mem.is_null() {
         let err = os_err("GlobalAlloc");
         CloseClipboard();
         return Err(err);
      }
      let locked = GlobalLock(mem);
      if locked.is_null() {
         let err = os_err("GlobalLock");
         GlobalFree(mem);
         CloseClipboard();
         return Err(err);
      }
      ptr::copy_nonoverlapping(units.as_ptr(), locked.cast::<u16>(), units.len());
      GlobalUnlock(mem);
      if SetClipboardData(CF_UNICODETEXT, mem).is_null() {
         let err = os_err("SetClipboardData");
         GlobalFree(mem);
         CloseClipboard();
         return Err(err);
      }
      CloseClipboard();
   }
   Ok(())
}

/// Opens `target` from a thread of its own. `ShellExecuteW` pumps window
/// messages while it works, and from Discord's UI thread in the middle of an
/// event (the `DevTools` shortcut, a link) that pump re-enters GPUI, which
/// panics on the `App` it already borrowed and takes Discord down.
fn open(target: &str) -> Result<(), Error> {
   let target = target.to_owned();
   std::thread::Builder::new()
      .name("sunbird-open".to_owned())
      .spawn(move || {
         // The target is not logged: the DevTools URL carries the debug
         // shell's token.
         if let Err(err) = shell_open(&target) {
            log::warn!("open: {err}");
         }
      })
      .map(drop)
      .map_err(|err| {
         Error::Platform {
            message: format!("open: {err}"),
         }
      })
}

/// `ShellExecuteW` with COM set up first, as it needs for the shell
/// extensions it may hand `target` to.
fn shell_open(target: &str) -> Result<(), Error> {
   /// `COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE`.
   const COINIT: u32 = 0x2 | 0x4;
   // SAFETY: initializes COM for this new thread only, and is undone below
   // when it succeeded.
   let com = unsafe { CoInitializeEx(ptr::null_mut(), COINIT) } >= 0;
   let opened = shell_execute(target);
   if com {
      // SAFETY: pairs the successful `CoInitializeEx` above on this thread.
      unsafe { CoUninitialize() };
   }
   opened
}

fn shell_execute(target: &str) -> Result<(), Error> {
   let op = wide("open");
   let target = wide(target);
   // SAFETY: NUL-terminated UTF-16 strings passed to ShellExecuteW.
   let result = unsafe {
      ShellExecuteW(
         ptr::null_mut(),
         op.as_ptr(),
         target.as_ptr(),
         ptr::null(),
         ptr::null(),
         SW_SHOWNORMAL,
      )
   };
   if result <= 32 {
      return Err(Error::Platform {
         message: format!("ShellExecuteW failed with code {result}"),
      });
   }
   Ok(())
}

/// Opens the native Windows file picker filtered to `pick`'s extensions.
fn pick_path(pick: &Pick) -> Option<PathBuf> {
   let mut file_buf = vec![0u16; 32_768];
   let patterns = pick.patterns();
   let filter: Vec<u16> = format!(
      "{} ({})\0{}\0All Files (*.*)\0*.*\0\0",
      pick.label,
      patterns.join(", "),
      patterns.join(";"),
   )
   .encode_utf16()
   .collect();
   let title = wide(pick.title);
   let def_ext = wide(pick.extensions.first().copied().unwrap_or_default());
   #[expect(
      clippy::cast_possible_truncation,
      reason = "OPENFILENAMEW is 152 bytes"
   )]
   let mut ofn = OpenFileNameW {
      l_struct_size:       size_of::<OpenFileNameW>() as u32,
      hwnd_owner:          ptr::null_mut(),
      h_instance:          ptr::null_mut(),
      lpstr_filter:        filter.as_ptr(),
      lpstr_custom_filter: ptr::null_mut(),
      n_max_cust_filter:   0,
      n_filter_index:      1,
      lpstr_file:          file_buf.as_mut_ptr(),
      n_max_file:          u32::try_from(file_buf.len()).unwrap_or(32_768),
      lpstr_file_title:    ptr::null_mut(),
      n_max_file_title:    0,
      lpstr_initial_dir:   ptr::null(),
      lpstr_title:         title.as_ptr(),
      flags:               OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER,
      n_file_offset:       0,
      n_file_extension:    0,
      lpstr_def_ext:       def_ext.as_ptr(),
      l_cust_data:         0,
      lpfn_hook:           ptr::null(),
      lp_template_name:    ptr::null(),
      pv_reserved:         ptr::null_mut(),
      dw_reserved:         0,
      flags_ex:            0,
   };
   // SAFETY: all pointers in `ofn` stay valid for the duration of the modal
   // `GetOpenFileNameW` call.
   if unsafe { GetOpenFileNameW(&raw mut ofn) } == 0 {
      return None;
   }
   let nul = file_buf
      .iter()
      .position(|&c| c == 0)
      .unwrap_or(file_buf.len());
   Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..nul])))
}

/// `MB_SETFOREGROUND | MB_TOPMOST`, so a box opened from a worker thread
/// shows over Discord instead of behind it.
const MB_FRONT: u32 = 0x0001_0000 | 0x0004_0000;
const MB_ICONWARNING: u32 = 0x30;
const MB_YESNO: u32 = 0x4;
const IDYES: i32 = 6;

fn message_box(title: &str, body: &str, kind: u32) -> i32 {
   let (title, body) = (wide(title), wide(body));
   // SAFETY: both strings are NUL-terminated and outlive the call.
   unsafe {
      MessageBoxW(
         ptr::null_mut(),
         body.as_ptr(),
         title.as_ptr(),
         kind | MB_FRONT,
      )
   }
}

/// `HKEY_CURRENT_USER`, a sign-extended predefined handle.
const HKEY_CURRENT_USER: isize = 0x8000_0001_u32.cast_signed() as isize;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_MORE_DATA: i32 = 234;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Kittycord Phoenix";
const PROTOCOL_KEY: &str = r"Software\Classes\discord";
const LINK_KEY: &str = r"Software\Classes\discord\shell\open\command";
const KEY_NOTIFY: u32 = 0x0010;
const REG_NOTIFY_CHANGE_LAST_SET: u32 = 0x0004;
const RRF_RT_REG_SZ: u32 = 0x0002;
const INFINITE: u32 = u32::MAX;

#[link(name = "advapi32")]
unsafe extern "system" {
   fn RegCreateKeyExW(
      key: isize,
      sub_key: *const u16,
      reserved: u32,
      class: *const u16,
      options: u32,
      desired: u32,
      security: *const c_void,
      result: *mut isize,
      disposition: *mut u32,
   ) -> i32;
   fn RegSetValueExW(
      key: isize,
      name: *const u16,
      reserved: u32,
      kind: u32,
      data: *const u8,
      len: u32,
   ) -> i32;
   fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
   fn RegEnumValueW(
      key: isize,
      index: u32,
      name: *mut u16,
      name_len: *mut u32,
      reserved: *mut u32,
      kind: *mut u32,
      data: *mut u8,
      data_len: *mut u32,
   ) -> i32;
   fn RegGetValueW(
      key: isize,
      sub_key: *const u16,
      value: *const u16,
      flags: u32,
      kind: *mut u32,
      data: *mut c_void,
      len: *mut u32,
   ) -> i32;
   fn RegNotifyChangeKeyValue(
      key: isize,
      watch_subtree: i32,
      filter: u32,
      event: *mut c_void,
      asynchronous: i32,
   ) -> i32;
   fn RegCloseKey(key: isize) -> i32;
}

/// `launcher` quoted and followed by `args`, as a Run value. UTF-16 keeps a
/// name that is not valid Unicode intact, and file names cannot hold `"`.
fn run_command(launcher: &Path, args: &str) -> Vec<u16> {
   use std::os::windows::ffi::OsStrExt as _;

   let quote = u16::from(b'"');
   std::iter::once(quote)
      .chain(launcher.as_os_str().encode_wide())
      .chain([quote])
      .chain(args.encode_utf16())
      .chain([0])
      .collect()
}

/// `%LOCALAPPDATA%\Sunbird\sunbird.exe`, or the launcher that started this
/// Discord when it is an installed `sunbird.exe`.
fn launcher() -> Option<PathBuf> {
   let started = std::env::var_os("SUNBIRD_RESTART_EXE")
      .map(PathBuf::from)
      .filter(|path| {
         path.is_file()
            && path
               .file_name()
               .is_some_and(|name| name.eq_ignore_ascii_case("kittycord-phoenix.exe"))
      });
   started.or_else(|| {
      let installed = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
         .join("Kittycord").join("phoenix")
         .join("kittycord-phoenix.exe");
      installed.is_file().then_some(installed)
   })
}

fn set_autostart(mode: Autostart) -> Result<(), Error> {
   let command = match mode {
      Autostart::Disabled => None,
      Autostart::Normal => Some(run_command(&installed_launcher()?, "")),
      Autostart::Minimized => Some(run_command(&installed_launcher()?, " -- --start-minimized")),
   };
   write_units(RUN_KEY, RUN_VALUE, command.as_deref())
}

/// Keeps `discord://` links on the launcher. Discord registers its own exe
/// on every start, later than Sunbird starts, so a link clicked while Discord
/// is closed would open it without Sunbird. Registrations naming another exe,
/// like the Electron client's, stay untouched.
fn claim_links() -> Result<(), Error> {
   let command = format!("\"{}\" -- --url -- \"%1\"", installed_launcher()?.display());
   let phoenix = phoenix_exe()?;
   let watched = open_key(PROTOCOL_KEY, KEY_NOTIFY)?;
   spawn_watch("discord links", watched, move || {
      let reclaim = read_value(LINK_KEY, "")
         .is_none_or(|current| current != command && current.to_lowercase().contains(&phoenix));
      if reclaim { write_value(LINK_KEY, "", Some(&command)) } else { Ok(()) }
   })
}

/// Sends Discord's own start-at-login entry through the launcher. Discord's
/// "open on startup" switch writes a Run value naming its exe, which starts it
/// at login without Sunbird, behind the access gate. Where Sunbird's own entry
/// exists the value is deleted instead, so login never starts Discord twice.
fn claim_startup() -> Result<(), Error> {
   let launcher = installed_launcher()?.display().to_string();
   let launcher_lower = launcher.to_lowercase();
   let phoenix = phoenix_exe()?;
   let watched = open_key(RUN_KEY, KEY_NOTIFY)?;
   spawn_watch("discord startup", watched, move || {
      let ours = read_value(RUN_KEY, RUN_VALUE).is_some();
      for (name, command) in string_values(RUN_KEY)? {
         if name == RUN_VALUE {
            continue;
         }
         let lower = command.to_lowercase();
         if ours && (lower.contains(&phoenix) || lower.contains(&launcher_lower)) {
            write_value(RUN_KEY, &name, None)?;
         } else if let Some(args) =
            lower.find(&phoenix).and_then(|at| command.get(at + phoenix.len()..))
         {
            let rerouted = format!("\"{launcher}\"{}", args.trim_start_matches('"'));
            write_value(RUN_KEY, &name, Some(&rerouted))?;
         }
      }
      Ok(())
   })
}

/// This Discord's exe path, lowercased for matching registry commands.
fn phoenix_exe() -> Result<String, Error> {
   std::env::current_exe()
      .map(|exe| exe.display().to_string().to_lowercase())
      .map_err(|err| {
         Error::Platform {
            message: format!("current exe: {err}"),
         }
      })
}

/// Runs `check` now and again after every change under `watched`, on a thread
/// of its own, until it fails.
fn spawn_watch(
   what: &'static str,
   watched: isize,
   mut check: impl FnMut() -> Result<(), Error> + Send + 'static,
) -> Result<(), Error> {
   let watch = move || {
      // SAFETY: an unnamed auto-reset event with default security.
      let changed = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
      if changed.is_null() {
         log::warn!("{what}: CreateEventW: {}", std::io::Error::last_os_error());
         return;
      }
      loop {
         // Armed before the check, so a write between the check and the wait
         // still signals.
         // SAFETY: `watched` is open with KEY_NOTIFY and `changed` is a live
         // event.
         let armed =
            unsafe { RegNotifyChangeKeyValue(watched, 1, REG_NOTIFY_CHANGE_LAST_SET, changed, 1) };
         if armed != 0 {
            let err = std::io::Error::from_raw_os_error(armed);
            log::warn!("{what}: RegNotifyChangeKeyValue: {err}");
            return;
         }
         if let Err(err) = check() {
            log::warn!("{what}: {err}");
            return;
         }
         // SAFETY: `changed` is a live event handle.
         unsafe { WaitForSingleObject(changed, INFINITE) };
      }
   };
   thread::Builder::new()
      .name(format!("sunbird-{}", what.replace(' ', "-")))
      .spawn(watch)
      .map(drop)
      .map_err(|err| {
         Error::Platform {
            message: format!("{what} thread: {err}"),
         }
      })
}

/// Value `name` of `HKEY_CURRENT_USER\{sub_key}`, when it is a string. An
/// empty `name` is the key's default value.
fn read_value(sub_key: &str, name: &str) -> Option<String> {
   let sub_key = wide(sub_key);
   let name = (!name.is_empty()).then(|| wide(name));
   let mut buf = [0u16; 1024];
   let mut len = u32::try_from(size_of_val(&buf)).unwrap_or(u32::MAX);
   // SAFETY: `sub_key` and `name` are NUL-terminated and `len` is `buf`'s size
   // in bytes.
   let read = unsafe {
      RegGetValueW(
         HKEY_CURRENT_USER,
         sub_key.as_ptr(),
         name.as_ref().map_or(ptr::null(), Vec::as_ptr),
         RRF_RT_REG_SZ,
         ptr::null_mut(),
         buf.as_mut_ptr().cast(),
         &raw mut len,
      )
   };
   if read != 0 {
      return None;
   }
   Some(utf16_text(&buf[..len as usize / 2]))
}

/// The string values of `HKEY_CURRENT_USER\{sub_key}` as names and data.
fn string_values(sub_key: &str) -> Result<Vec<(String, String)>, Error> {
   let key = open_key(sub_key, KEY_QUERY_VALUE)?;
   let mut values = Vec::new();
   let mut result = Ok(());
   for index in 0.. {
      let mut name = [0u16; 256];
      let mut data = [0u16; 2048];
      let mut name_len = u32::try_from(name.len()).unwrap_or(u32::MAX);
      let mut data_len = u32::try_from(size_of_val(&data)).unwrap_or(u32::MAX);
      let mut kind = 0;
      // SAFETY: `key` is open for queries, and each length is its buffer's
      // size, in characters for the name and bytes for the data.
      let read = unsafe {
         RegEnumValueW(
            key,
            index,
            name.as_mut_ptr(),
            &raw mut name_len,
            ptr::null_mut(),
            &raw mut kind,
            data.as_mut_ptr().cast(),
            &raw mut data_len,
         )
      };
      match read {
         0 if kind == REG_SZ => {
            values.push((
               String::from_utf16_lossy(&name[..name_len as usize]),
               utf16_text(&data[..data_len as usize / 2]),
            ));
         },
         0 | ERROR_MORE_DATA => {},
         ERROR_NO_MORE_ITEMS => break,
         err => {
            result = Err(reg_err("RegEnumValueW", err));
            break;
         },
      }
   }
   // SAFETY: opened above and closed once.
   unsafe { RegCloseKey(key) };
   result.map(|()| values)
}

fn utf16_text(units: &[u16]) -> String {
   String::from_utf16_lossy(units.strip_suffix(&[0]).unwrap_or(units))
}

fn installed_launcher() -> Result<PathBuf, Error> {
   launcher().ok_or_else(|| {
      Error::Platform {
         message: "the Kittycord launcher is not installed".to_owned(),
      }
   })
}

/// Sets `name` under `HKEY_CURRENT_USER\{sub_key}` to `value`, or deletes it
/// for `None`. An empty `name` is the key's default value.
fn write_value(sub_key: &str, name: &str, value: Option<&str>) -> Result<(), Error> {
   let value = value.map(wide);
   write_units(sub_key, name, value.as_deref())
}

/// Sets `name` under `HKEY_CURRENT_USER\{sub_key}` to the UTF-16 `value`,
/// including its terminator, or deletes it for `None`.
fn write_units(sub_key: &str, name: &str, value: Option<&[u16]>) -> Result<(), Error> {
   let key = open_key(sub_key, KEY_SET_VALUE)?;
   let name = wide(name);
   let result = value.map_or_else(
      || {
         // SAFETY: `key` is open for setting values and `name` is
         // NUL-terminated.
         let deleted = unsafe { RegDeleteValueW(key, name.as_ptr()) };
         if deleted == 0 || deleted == ERROR_FILE_NOT_FOUND {
            Ok(())
         } else {
            Err(reg_err("RegDeleteValueW", deleted))
         }
      },
      |value| {
         let len = u32::try_from(size_of_val(value)).unwrap_or(u32::MAX);
         // SAFETY: `key` is open for setting values and `value` is a
         // NUL-terminated UTF-16 string of `len` bytes.
         let set =
            unsafe { RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), len) };
         if set == 0 {
            Ok(())
         } else {
            Err(reg_err("RegSetValueExW", set))
         }
      },
   );
   // SAFETY: opened above and closed once.
   unsafe { RegCloseKey(key) };
   result
}

/// Opens or creates `HKEY_CURRENT_USER\{sub_key}` with `access`.
fn open_key(sub_key: &str, access: u32) -> Result<isize, Error> {
   let sub_key = wide(sub_key);
   let mut key = 0;
   // SAFETY: `sub_key` is NUL-terminated and `key` receives the opened handle.
   let opened = unsafe {
      RegCreateKeyExW(
         HKEY_CURRENT_USER,
         sub_key.as_ptr(),
         0,
         ptr::null(),
         0,
         access,
         ptr::null(),
         &raw mut key,
         ptr::null_mut(),
      )
   };
   if opened == 0 {
      Ok(key)
   } else {
      Err(reg_err("RegCreateKeyExW", opened))
   }
}

fn reg_err(what: &str, code: i32) -> Error {
   Error::Platform {
      message: format!("{what}: {}", std::io::Error::from_raw_os_error(code)),
   }
}

pub struct Host;

impl DesktopHost for Host {
   fn alert(title: &str, body: &str) {
      message_box(title, body, MB_ICONWARNING);
   }

   fn confirm(title: &str, body: &str) -> bool {
      message_box(title, body, MB_YESNO | MB_ICONWARNING) == IDYES
   }

   fn launcher() -> Option<PathBuf> {
      launcher()
   }

   fn set_autostart(mode: Autostart) -> Result<(), Error> {
      set_autostart(mode)
   }

   fn claim_links() -> Result<(), Error> {
      claim_links()
   }

   fn claim_startup() -> Result<(), Error> {
      claim_startup()
   }

   fn copy(text: &str) -> Result<(), Error> {
      copy(text)
   }

   fn open(target: &str) -> Result<(), Error> {
      open(target)
   }

   fn pick_path(pick: &Pick) -> Option<PathBuf> {
      pick_path(pick)
   }

   fn notify(title: &str, body: &str) {
      balloon(title, body);
   }

   fn notify_caps() -> crate::NotifyCaps {
      toast::caps()
   }

   fn ask(ask: &crate::Ask<'_>) -> bool {
      toast::ask(ask)
   }

   fn progress(progress: &crate::Progress<'_>) -> bool {
      toast::progress(progress)
   }

   fn start_tray() {
      start_tray();
   }
}

/// Toast notifications through the Windows Runtime, for what tray balloons
/// can't show: buttons, and a progress bar updated in place. Windows shows
/// toasts only for a registered app id, so Sunbird registers its own under
/// `HKCU\Software\Classes\AppUserModelId`, and a press reaches the toast's
/// `Activated` event while Discord runs. The interfaces are called through
/// their vtables, in the slot order of the Windows SDK's
/// `windows.ui.notifications.h` and `windows.data.xml.dom.h`.
mod toast {
   use std::{
      collections::HashMap,
      ffi::c_void,
      fmt::Write as _,
      panic::{
         AssertUnwindSafe,
         catch_unwind,
      },
      ptr,
      sync::{
         Mutex,
         OnceLock,
         PoisonError,
         atomic::{
            AtomicU32,
            Ordering,
         },
      },
      thread,
   };

   use crate::{
      Ask,
      NotifyCaps,
      Progress,
   };

   type HResult = i32;
   type HString = *mut c_void;

   #[repr(C)]
   #[derive(PartialEq, Eq)]
   struct Guid(u32, u16, u16, [u8; 8]);

   const IID_UNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
   const IID_AGILE: Guid = Guid(0x94EA_2B94, 0xE9CC, 0x49E0, [
      0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90,
   ]);
   const IID_MANAGER_STATICS: Guid = Guid(0x50AC_103F, 0xD235, 0x4598, [
      0xBB, 0xEF, 0x98, 0xFE, 0x4D, 0x1A, 0x3A, 0xD4,
   ]);
   const IID_NOTIFIER2: Guid = Guid(0x3543_89C6, 0x7C01, 0x4BD5, [
      0x9C, 0x20, 0x60, 0x43, 0x40, 0xCD, 0x2B, 0x74,
   ]);
   const IID_TOAST_FACTORY: Guid = Guid(0x0412_4B20, 0x82C6, 0x4229, [
      0xB1, 0x09, 0xFD, 0x9E, 0xD4, 0x66, 0x2B, 0x53,
   ]);
   const IID_XML_IO: Guid = Guid(0x6CD0_E74E, 0xEE65, 0x4489, [
      0x9E, 0xBF, 0xCA, 0x43, 0xE8, 0x7B, 0xA6, 0x37,
   ]);
   const IID_XML_DOCUMENT: Guid = Guid(0xF7F3_A506, 0x1E87, 0x42D6, [
      0xBC, 0xFB, 0xB8, 0xC8, 0x09, 0xFA, 0x54, 0x94,
   ]);
   const IID_TOAST2: Guid = Guid(0x9DFB_9FD1, 0x143A, 0x490E, [
      0x90, 0xBF, 0xB9, 0xFB, 0xA7, 0x13, 0x2D, 0xE7,
   ]);
   const IID_TOAST4: Guid = Guid(0x1515_4935, 0x28EA, 0x4727, [
      0x88, 0xE9, 0xC5, 0x86, 0x80, 0xE2, 0xD1, 0x18,
   ]);
   const IID_DATA: Guid = Guid(0x9FFD_2312, 0x9D6A, 0x4AAF, [
      0xB6, 0xAC, 0xFF, 0x17, 0xF0, 0xC1, 0xF2, 0x80,
   ]);
   /// `IMap<HSTRING, HSTRING>`.
   const IID_STRING_MAP: Guid = Guid(0xF6D1_F700, 0x49C2, 0x52AE, [
      0x81, 0x54, 0x82, 0x6F, 0x99, 0x08, 0x77, 0x3C,
   ]);
   /// `TypedEventHandler<ToastNotification, IInspectable>`.
   const IID_ACTIVATED_HANDLER: Guid = Guid(0xAB54_DE2D, 0x97D9, 0x5528, [
      0xB6, 0xAD, 0x10, 0x5A, 0xFE, 0x15, 0x65, 0x30,
   ]);
   const IID_ACTIVATED_ARGS: Guid = Guid(0xE3BF_92F3, 0xC197, 0x436F, [
      0x82, 0x65, 0x06, 0x25, 0x82, 0x4F, 0x8D, 0xAC,
   ]);

   const S_OK: HResult = 0;
   const E_NOINTERFACE: HResult = 0x8000_4002_u32.cast_signed();
   const RO_INIT_MULTITHREADED: i32 = 1;

   const APP_ID: &str = "tools.sunbird.Sunbird";
   const APP_KEY: &str = r"Software\Classes\AppUserModelId\tools.sunbird.Sunbird";
   const GROUP: &str = "sunbird";

   #[link(name = "runtimeobject")]
   unsafe extern "system" {
      fn RoInitialize(kind: i32) -> HResult;
      fn RoGetActivationFactory(class: HString, iid: *const Guid, out: *mut *mut c_void)
      -> HResult;
      fn RoActivateInstance(class: HString, out: *mut *mut c_void) -> HResult;
      fn WindowsCreateString(text: *const u16, len: u32, out: *mut HString) -> HResult;
      fn WindowsDeleteString(text: HString) -> HResult;
      fn WindowsGetStringRawBuffer(text: HString, len: *mut u32) -> *const u16;
   }

   type QueryFn = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HResult;
   type RefFn = unsafe extern "system" fn(*mut c_void) -> u32;
   type StringFn = unsafe extern "system" fn(*mut c_void, HString) -> HResult;
   type ObjectFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HResult;
   type MakeFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HResult;
   type OutFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult;
   type NamedFn = unsafe extern "system" fn(*mut c_void, HString, *mut *mut c_void) -> HResult;
   type InsertFn = unsafe extern "system" fn(*mut c_void, HString, HString, *mut u8) -> HResult;
   type SequenceFn = unsafe extern "system" fn(*mut c_void, u32) -> HResult;
   type HandleFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> HResult;
   type UpdateFn =
      unsafe extern "system" fn(*mut c_void, *mut c_void, HString, HString, *mut i32) -> HResult;

   /// An owned `HSTRING`.
   struct Text(HString);

   impl Text {
      fn new(text: &str) -> Option<Self> {
         let units = text.encode_utf16().collect::<Vec<u16>>();
         let mut out = ptr::null_mut();
         // SAFETY: `units` holds `len` UTF-16 units, copied into the new
         // string, and `out` is a live local.
         let made = unsafe {
            WindowsCreateString(
               units.as_ptr(),
               u32::try_from(units.len()).ok()?,
               &raw mut out,
            )
         };
         (made == S_OK).then_some(Self(out))
      }

      /// The text of a borrowed `HSTRING`, empty for null.
      fn read(text: HString) -> String {
         let mut len = 0u32;
         // SAFETY: `text` is a live `HSTRING` or null, which reads as empty.
         let units = unsafe { WindowsGetStringRawBuffer(text, &raw mut len) };
         if units.is_null() {
            return String::new();
         }
         // SAFETY: the buffer holds `len` units while `text` lives.
         String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(units, len as usize) })
      }
   }

   impl Drop for Text {
      fn drop(&mut self) {
         // SAFETY: created by `WindowsCreateString` and deleted once.
         unsafe { WindowsDeleteString(self.0) };
      }
   }

   /// An owned interface pointer, released on drop.
   struct Com(*mut c_void);

   // SAFETY: the toast, notifier, XML and notification data objects are
   // agile WinRT objects, which any thread may call and release.
   unsafe impl Send for Com {}

   impl Com {
      fn from(raw: *mut c_void) -> Option<Self> {
         (!raw.is_null()).then_some(Self(raw))
      }

      /// Slot `at` of the vtable.
      ///
      /// # Safety
      ///
      /// `at` must be a slot of the interface this pointer is, and `F` its
      /// signature.
      unsafe fn slot<F: Copy>(&self, at: usize) -> F {
         // SAFETY: a COM pointer points at its vtable pointer, and the caller
         // names a slot inside that vtable with its signature.
         unsafe {
            let vtable = *self.0.cast::<*const *const c_void>();
            std::mem::transmute_copy::<*const c_void, F>(&*vtable.add(at))
         }
      }

      fn query(&self, iid: &Guid) -> Option<Self> {
         let mut out = ptr::null_mut();
         // SAFETY: slot 0 of every interface is `QueryInterface`.
         let found = unsafe { self.slot::<QueryFn>(0)(self.0, iid, &raw mut out) };
         if found == S_OK { Self::from(out) } else { None }
      }

      /// Calls a slot that takes one `HSTRING`.
      fn put(&self, at: usize, text: &str) -> Option<()> {
         let text = Text::new(text)?;
         // SAFETY: callers name a slot taking `(this, HSTRING)`.
         let done = unsafe { self.slot::<StringFn>(at)(self.0, text.0) };
         (done == S_OK).then_some(())
      }
   }

   impl Drop for Com {
      fn drop(&mut self) {
         // SAFETY: slot 2 of every interface is `Release`, and this owns one
         // reference.
         unsafe { self.slot::<RefFn>(2)(self.0) };
      }
   }

   fn factory(class: &str, iid: &Guid) -> Option<Com> {
      let class = Text::new(class)?;
      let mut out = ptr::null_mut();
      // SAFETY: `class` is a live `HSTRING` and `out` a live local.
      let found = unsafe { RoGetActivationFactory(class.0, iid, &raw mut out) };
      if found == S_OK { Com::from(out) } else { None }
   }

   fn activate(class: &str) -> Option<Com> {
      let class = Text::new(class)?;
      let mut out = ptr::null_mut();
      // SAFETY: as in `factory`.
      let made = unsafe { RoActivateInstance(class.0, &raw mut out) };
      if made == S_OK { Com::from(out) } else { None }
   }

   /// This app id's notifier, after registering the id.
   fn notifier() -> Option<Com> {
      static REGISTERED: OnceLock<bool> = OnceLock::new();
      let registered = *REGISTERED.get_or_init(|| {
         super::write_value(APP_KEY, "DisplayName", Some("Kittycord"))
            .inspect_err(|err| log::info!("toast: {err}"))
            .is_ok()
      });
      if !registered {
         return None;
      }
      let manager = factory(
         "Windows.UI.Notifications.ToastNotificationManager",
         &IID_MANAGER_STATICS,
      )?;
      let id = Text::new(APP_ID)?;
      let mut out = ptr::null_mut();
      // SAFETY: slot 7 of `IToastNotificationManagerStatics` is
      // `CreateToastNotifierWithId(HSTRING, IToastNotifier**)`.
      let made = unsafe { manager.slot::<NamedFn>(7)(manager.0, id.0, &raw mut out) };
      if made == S_OK { Com::from(out) } else { None }
   }

   /// What a press reaches: the toast's tag, and the button's arguments.
   #[repr(C)]
   struct Handler {
      vtable: *const HandlerVtable,
      refs:   AtomicU32,
      tag:    String,
   }

   #[repr(C)]
   struct HandlerVtable {
      query:   unsafe extern "system" fn(*mut Handler, *const Guid, *mut *mut c_void) -> HResult,
      add_ref: unsafe extern "system" fn(*mut Handler) -> u32,
      release: unsafe extern "system" fn(*mut Handler) -> u32,
      invoke:  unsafe extern "system" fn(*mut Handler, *mut c_void, *mut c_void) -> HResult,
   }

   static HANDLER_VTABLE: HandlerVtable = HandlerVtable {
      query:   handler_query,
      add_ref: handler_add_ref,
      release: handler_release,
      invoke:  handler_invoke,
   };

   unsafe extern "system" fn handler_query(
      this: *mut Handler,
      iid: *const Guid,
      out: *mut *mut c_void,
   ) -> HResult {
      if out.is_null() || iid.is_null() {
         return E_NOINTERFACE;
      }
      // SAFETY: COM passes a live IID and out pointer, and `this` is a live
      // `Handler` while it holds a reference.
      unsafe {
         let iid = &*iid;
         if *iid == IID_UNKNOWN || *iid == IID_AGILE || *iid == IID_ACTIVATED_HANDLER {
            handler_add_ref(this);
            *out = this.cast();
            S_OK
         } else {
            *out = ptr::null_mut();
            E_NOINTERFACE
         }
      }
   }

   unsafe extern "system" fn handler_add_ref(this: *mut Handler) -> u32 {
      // SAFETY: `this` is live while COM holds a reference to it.
      unsafe { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
   }

   unsafe extern "system" fn handler_release(this: *mut Handler) -> u32 {
      // SAFETY: as in `handler_add_ref`; the last reference frees the
      // `Box` it came from.
      unsafe {
         let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
         if left == 0 {
            drop(Box::from_raw(this));
         }
         left
      }
   }

   unsafe extern "system" fn handler_invoke(
      this: *mut Handler,
      _sender: *mut c_void,
      args: *mut c_void,
   ) -> HResult {
      // A panic must not unwind into Windows, which would abort Discord.
      let _ = catch_unwind(AssertUnwindSafe(|| {
         let Some(args) = Com::from(args) else {
            return;
         };
         // `args` is borrowed, so the query's own reference is what drops.
         let Some(activated) = args.query(&IID_ACTIVATED_ARGS) else {
            std::mem::forget(args);
            return;
         };
         std::mem::forget(args);
         let mut text = ptr::null_mut();
         // SAFETY: slot 6 of `IToastActivatedEventArgs` is
         // `get_Arguments(HSTRING*)`.
         let read = unsafe { activated.slot::<OutFn>(6)(activated.0, &raw mut text) };
         if read != S_OK {
            return;
         }
         let button = Text::read(text);
         // SAFETY: `get_Arguments` handed over this `HSTRING`.
         unsafe { WindowsDeleteString(text) };
         // SAFETY: `this` is live for the call.
         let tag = unsafe { (*this).tag.clone() };
         if !button.is_empty() {
            crate::pressed(&tag, &button);
         }
      }));
      S_OK
   }

   /// Toasts on screen by tag, kept alive so their `Activated` handlers stay
   /// registered, and whether each is a progress toast.
   static SHOWN: Mutex<Option<HashMap<String, (Com, bool)>>> = Mutex::new(None);
   static SEQUENCE: AtomicU32 = AtomicU32::new(1);

   fn escape(text: &str) -> String {
      text
         .replace('&', "&amp;")
         .replace('<', "&lt;")
         .replace('>', "&gt;")
         .replace('"', "&quot;")
         .replace('\'', "&apos;")
   }

   fn actions(buttons: &[(&str, &str)]) -> String {
      if buttons.is_empty() {
         return String::new();
      }
      let mut xml = "<actions>".to_owned();
      for (id, label) in buttons {
         let _ = write!(
            xml,
            r#"<action content="{}" arguments="{}" activationType="foreground"/>"#,
            escape(label),
            escape(id)
         );
      }
      xml.push_str("</actions>");
      xml
   }

   /// Values for the `{progress...}` bindings of a progress toast.
   fn data(fraction: f32, status: &str) -> Option<Com> {
      let data = activate("Windows.UI.Notifications.NotificationData")?.query(&IID_DATA)?;
      let mut values = ptr::null_mut();
      // SAFETY: slot 6 of `INotificationData` is `get_Values(IMap**)`.
      if unsafe { data.slot::<OutFn>(6)(data.0, &raw mut values) } != S_OK {
         return None;
      }
      let values = Com::from(values)?.query(&IID_STRING_MAP)?;
      let fraction = format!("{:.3}", fraction.clamp(0.0, 1.0));
      for (key, value) in [
         ("progressValue", fraction.as_str()),
         ("progressStatus", status),
      ] {
         let (key, value) = (Text::new(key)?, Text::new(value)?);
         let mut replaced = 0u8;
         // SAFETY: slot 10 of `IMap<HSTRING, HSTRING>` is
         // `Insert(HSTRING, HSTRING, boolean*)`.
         let inserted =
            unsafe { values.slot::<InsertFn>(10)(values.0, key.0, value.0, &raw mut replaced) };
         if inserted != S_OK {
            return None;
         }
      }
      // SAFETY: slot 8 of `INotificationData` is `put_SequenceNumber(u32)`.
      let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
      unsafe { data.slot::<SequenceFn>(8)(data.0, sequence) };
      Some(data)
   }

   /// Shows `xml` as `tag`'s toast, replacing the one before it.
   fn show(tag: &str, xml: &str, data: Option<&Com>, progress: bool) -> Option<()> {
      let notifier = notifier()?;
      let document = activate("Windows.Data.Xml.Dom.XmlDocument")?;
      document.query(&IID_XML_IO)?.put(6, xml)?;
      let document = document.query(&IID_XML_DOCUMENT)?;
      let maker = factory(
         "Windows.UI.Notifications.ToastNotification",
         &IID_TOAST_FACTORY,
      )?;
      let mut toast = ptr::null_mut();
      // SAFETY: slot 6 of `IToastNotificationFactory` is
      // `CreateToastNotification(IXmlDocument*, IToastNotification**)`.
      if unsafe { maker.slot::<MakeFn>(6)(maker.0, document.0, &raw mut toast) } != S_OK {
         return None;
      }
      let toast = Com::from(toast)?;
      let tagged = toast.query(&IID_TOAST2)?;
      tagged.put(6, tag)?;
      tagged.put(8, GROUP)?;
      if let Some(data) = data {
         let bound = toast.query(&IID_TOAST4)?;
         // SAFETY: slot 7 of `IToastNotification4` is
         // `put_Data(INotificationData*)`.
         if unsafe { bound.slot::<ObjectFn>(7)(bound.0, data.0) } != S_OK {
            return None;
         }
      }
      let handler = Box::into_raw(Box::new(Handler {
         vtable: &raw const HANDLER_VTABLE,
         refs:   AtomicU32::new(1),
         tag:    tag.to_owned(),
      }));
      let mut token = 0i64;
      // SAFETY: slot 11 of `IToastNotification` is
      // `add_Activated(TypedEventHandler*, EventRegistrationToken*)`, which
      // takes its own reference to `handler`.
      let added = unsafe { toast.slot::<HandleFn>(11)(toast.0, handler.cast(), &raw mut token) };
      // SAFETY: drops this function's reference; the toast keeps its own.
      unsafe { handler_release(handler) };
      if added != S_OK {
         return None;
      }
      // SAFETY: slot 6 of `IToastNotifier` is `Show(IToastNotification*)`.
      if unsafe { notifier.slot::<ObjectFn>(6)(notifier.0, toast.0) } != S_OK {
         return None;
      }
      SHOWN
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .get_or_insert_with(HashMap::new)
         .insert(tag.to_owned(), (toast, progress));
      Some(())
   }

   /// Runs `work` on a thread of its own in the multithreaded apartment, so
   /// the caller's thread never joins an apartment it didn't ask for.
   fn isolated(work: impl FnOnce() -> Option<()> + Send + 'static) -> bool {
      thread::Builder::new()
         .name("sunbird-toast".to_owned())
         .spawn(move || {
            // SAFETY: initializes this new thread, which nothing else uses.
            let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            init >= 0 && work().is_some()
         })
         .ok()
         .and_then(|worker| worker.join().ok())
         .unwrap_or(false)
   }

   pub fn caps() -> NotifyCaps {
      static CAPS: OnceLock<NotifyCaps> = OnceLock::new();
      *CAPS.get_or_init(|| {
         let actions = isolated(|| notifier().map(drop));
         let progress = actions && isolated(|| notifier()?.query(&IID_NOTIFIER2).map(drop));
         let caps = NotifyCaps { actions, progress };
         log::info!("toast: {caps:?}");
         caps
      })
   }

   pub fn ask(ask: &Ask<'_>) -> bool {
      let xml = format!(
         r#"<toast launch=""><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual>{}</toast>"#,
         escape(ask.title),
         escape(ask.body),
         actions(ask.buttons)
      );
      let tag = ask.tag.to_owned();
      isolated(move || show(&tag, &xml, None, false))
   }

   pub fn progress(progress: &Progress<'_>) -> bool {
      let tag = progress.tag.to_owned();
      let showing = SHOWN
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .as_ref()
         .and_then(|shown| shown.get(&tag))
         .is_some_and(|&(_, progress)| progress);
      let xml = format!(
         r#"<toast launch=""><visual><binding template="ToastGeneric"><text>{}</text><progress value="{{progressValue}}" status="{{progressStatus}}"/></binding></visual>{}</toast>"#,
         escape(progress.title),
         actions(progress.button.as_slice())
      );
      let (fraction, status) = (progress.fraction, progress.status.to_owned());
      isolated(move || {
         let data = data(fraction, &status)?;
         if !showing {
            return show(&tag, &xml, Some(&data), true);
         }
         let notifier = notifier()?.query(&IID_NOTIFIER2)?;
         let (tag, group) = (Text::new(&tag)?, Text::new(GROUP)?);
         let mut result = 0i32;
         // SAFETY: slot 6 of `IToastNotifier2` is
         // `UpdateWithTagAndGroup(INotificationData*, HSTRING, HSTRING,
         // NotificationUpdateResult*)`. A toast the user closed stays closed.
         let updated = unsafe {
            notifier.slot::<UpdateFn>(6)(notifier.0, data.0, tag.0, group.0, &raw mut result)
         };
         (updated == S_OK).then_some(())
      })
   }
}
