use std::{
   ffi::{
      OsStr,
      OsString,
      c_void,
   },
   os::windows::ffi::OsStrExt as _,
   path::PathBuf,
   ptr::{
      NonNull,
      null_mut,
   },
   sync::atomic::{
      AtomicPtr,
      Ordering,
   },
};

use phoenix_hook::{
   Inline,
   image::Image,
};
use phoenix_sigs::locate::{
   WINDOWS_RESTART_SCRIPT,
   windows_restart_script,
};

/// GPUI's restart script, relaunching through the launcher that started this
/// Discord so Sunbird loads again. Without one it restarts Discord as GPUI
/// would.
const RESTART_SCRIPT: &str = r#"$oldPid = $env:ZED_RESTART_PID
$exePath = $env:ZED_RESTART_EXECUTABLE
$arguments = $env:ZED_RESTART_ARGUMENTS
foreach ($name in 'PID','EXECUTABLE','ARGUMENTS') {
    Remove-Item "Env:ZED_RESTART_$name" -ErrorAction SilentlyContinue
}
$launcher = $env:SUNBIRD_RESTART_EXE
if ($launcher -and (Test-Path -LiteralPath $launcher -PathType Leaf)) {
    $exePath = $launcher
    $arguments = "$env:SUNBIRD_RESTART_ARGS $arguments"
}
while (Get-Process -Id $oldPid -ErrorAction SilentlyContinue) {
    Start-Sleep -Seconds 0.1
}
$opts = @{}
if ($arguments) { $opts.ArgumentList = $arguments }
Start-Process -FilePath $exePath @opts
"#;

/// Build 2498's Ctrl+R starts `Discord.exe --phoenix-relaunch <pid>`, which
/// waits for this process and starts Discord without Sunbird.
const RELAUNCH_FLAG: &[u8] = b"--phoenix-relaunch";

type CreateProcessW = unsafe extern "system" fn(
   app: *const u16,
   command: *mut u16,
   process_attrs: *mut c_void,
   thread_attrs: *mut c_void,
   inherit: i32,
   flags: u32,
   env: *mut c_void,
   dir: *const u16,
   startup: *mut c_void,
   info: *mut c_void,
) -> i32;

static CREATE_PROCESS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

#[link(name = "kernel32")]
unsafe extern "system" {
   fn GetModuleHandleW(name: *const u16) -> *mut c_void;
   fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

pub fn install(image: &Image<'static>) {
   redirect_script(image);
   hook_relaunch();
}

fn redirect_script(image: &Image<'static>) {
   let addr = match crate::located::get("locate::windows_restart_script", || {
      windows_restart_script(image)
   }) {
      Ok(addr) => addr,
      Err(err) => {
         log::warn!("could not redirect Discord restart: {err}");
         return;
      },
   };
   const {
      assert!(RESTART_SCRIPT.len() <= WINDOWS_RESTART_SCRIPT.len());
   }
   // GPUI passes the script as a Rust string slice, so keep its original
   // length.
   let mut script = [b' '; WINDOWS_RESTART_SCRIPT.len()];
   script[..RESTART_SCRIPT.len()].copy_from_slice(RESTART_SCRIPT.as_bytes());
   // SAFETY: the locator matched the script and Discord has yet to start.
   if let Err(err) = unsafe { image.write_code(addr, &script) } {
      log::warn!("could not redirect Discord restart: {err}");
   }
}

fn hook_relaunch() {
   let kernelbase = wide(OsStr::new("kernelbase.dll"));
   // SAFETY: a NUL-terminated name; kernelbase is loaded in every process.
   let module = unsafe { GetModuleHandleW(kernelbase.as_ptr()) };
   // SAFETY: a live module and a NUL-terminated name.
   let target = NonNull::new(unsafe { GetProcAddress(module, c"CreateProcessW".as_ptr().cast()) });
   let detour = NonNull::new((create_process_detour as *const ()).cast_mut().cast());
   let (Some(target), Some(detour)) = (target, detour) else {
      log::warn!("could not redirect Discord relaunch: no CreateProcessW in kernelbase");
      return;
   };
   // SAFETY: before Discord's threads run; the detour has CreateProcessW's
   // signature and reads the original from the slot sunhook fills first.
   if let Err(err) = unsafe { Inline::attach_into(target, detour, &CREATE_PROCESS) } {
      log::warn!("could not redirect Discord relaunch: {err}");
   }
}

unsafe extern "system" fn create_process_detour(
   app: *const u16,
   command: *mut u16,
   process_attrs: *mut c_void,
   thread_attrs: *mut c_void,
   inherit: i32,
   flags: u32,
   env: *mut c_void,
   dir: *const u16,
   startup: *mut c_void,
   info: *mut c_void,
) -> i32 {
   // SAFETY: sunhook stores the original before the jump goes in.
   let original = unsafe {
      std::mem::transmute::<*mut c_void, CreateProcessW>(CREATE_PROCESS.load(Ordering::Acquire))
   };
   // SAFETY: CreateProcessW takes a NUL-terminated command line or null.
   let mut relaunch = unsafe { is_relaunch(command) }
      .then(relaunch_command)
      .flatten();
   let (app, command) = match &mut relaunch {
      Some((launcher, line)) => (launcher.as_ptr(), line.as_mut_ptr()),
      None => (app, command),
   };
   // SAFETY: the caller's arguments, or the NUL-terminated relaunch strings
   // `relaunch` keeps alive across the call.
   unsafe {
      original(
         app,
         command,
         process_attrs,
         thread_attrs,
         inherit,
         flags,
         env,
         dir,
         startup,
         info,
      )
   }
}

/// # Safety
///
/// `command` is null or NUL-terminated.
unsafe fn is_relaunch(command: *const u16) -> bool {
   if command.is_null() {
      return false;
   }
   let mut len = 0;
   // SAFETY: NUL-terminated per the caller.
   while unsafe { *command.add(len) } != 0 {
      len += 1;
   }
   // SAFETY: `len` units were just read.
   let units = unsafe { std::slice::from_raw_parts(command, len) };
   units.windows(RELAUNCH_FLAG.len()).any(|window| {
      window
         .iter()
         .zip(RELAUNCH_FLAG)
         .all(|(&unit, &byte)| unit == u16::from(byte))
   })
}

/// The launcher and its command line, waiting for this process to exit,
/// both NUL-terminated.
fn relaunch_command() -> Option<(Vec<u16>, Vec<u16>)> {
   let started = std::env::var_os("SUNBIRD_RESTART_EXE")
      .map(PathBuf::from)
      .filter(|path| path.is_file());
   let Some(launcher) = started.or_else(phoenix_ui_desktop::launcher) else {
      log::warn!("Discord relaunch: no Sunbird launcher, Discord restarts without it");
      return None;
   };
   let mut line = OsString::from("\"");
   line.push(&launcher);
   line.push(format!("\" --wait-pid {} ", std::process::id()));
   line.push(std::env::var_os("SUNBIRD_RESTART_ARGS").unwrap_or_default());
   log::info!("Discord relaunch goes through {}", launcher.display());
   Some((wide(launcher.as_os_str()), wide(&line)))
}

fn wide(text: &OsStr) -> Vec<u16> {
   text.encode_wide().chain([0]).collect()
}
