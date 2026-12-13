//! `sunbird.exe`, the Windows launcher, also `phoenix-inject [phoenix.dll] [--
//! discord args]`.
//!
//! `Discord.exe` resolves its imports from System32 only (`DependentLoadFlags`
//! 0x800), so a DLL planted beside it is never loaded. This starts it
//! suspended and queues `LoadLibraryW(phoenix.dll)` as an APC on its main
//! thread, which runs once the OS loader finishes and before Discord's own
//! code. Quit Discord first: a second instance hands off to the running one
//! and exits.
//!
//! Without a DLL argument it installs itself to `%LOCALAPPDATA%\Sunbird` with
//! Start Menu and Desktop shortcuts, and fetches the site's newest
//! `phoenix.dll` there before each launch, replacing itself first when the
//! site ships a newer launcher. Discord's own files stay untouched, so its
//! updates never undo Sunbird. `--uninstall` removes both.
//!
//! `--channel <stable|prerelease>`, or `SUNBIRD_CHANNEL`, saves the update
//! channel in `launcher.conf` before the download, so an install whose
//! prerelease won't start can go back to stable without Sunbird's settings.
//!
//! `--discord <dir>`, or `SUNBIRD_DISCORD`, starts the Discord Phoenix in
//! `dir` (an install folder holding `app`, or the folder holding the
//! executable). Installing saves it in `discord.txt`, which later starts
//! follow. Without one saved, the launcher looks for Phoenix installs under
//! `%LOCALAPPDATA%` and asks which to use when it finds several.
//!
//! When it finds none, it offers to install Discord Phoenix into
//! `%LOCALAPPDATA%\DiscordPhoenix\app`, the official installer's folder: the
//! build the channel's `discord.json` pins, or the newest on one of Discord's
//! channels. `--install-discord` offers the same and replaces the Discord
//! there, keeping its data, then exits without starting it.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)] mod channel;
#[cfg(windows)] mod discord;
#[cfg(windows)] mod distro;
#[cfg(windows)] mod http;
#[cfg(windows)] mod install;
#[cfg(any(windows, test))] mod loaders;
#[cfg(windows)] mod shortcuts;
#[cfg(any(windows, test))] mod version_info;

#[cfg(windows)]
fn main() {
   misstep::install_panic_hook();
   if let Err(err) = windows::run() {
      windows::alert(&windows::describe(&err));
      std::process::exit(1);
   }
}

#[cfg(not(windows))]
fn main() {
   eprintln!("phoenix-inject only runs on Windows");
}

#[cfg(windows)]
mod windows {
   use std::{
      env,
      ffi::{
         OsStr,
         OsString,
         c_void,
      },
      fs,
      io,
      os::windows::ffi::{
         OsStrExt,
         OsStringExt,
      },
      path::{
         Path,
         PathBuf,
      },
      process::Command,
      ptr,
      sync::atomic::{
         AtomicBool,
         Ordering,
      },
      thread,
      time::Duration,
   };

   use misstep::{
      OptionExt,
      ResultExt,
   };

   type Handle = *mut c_void;

   #[repr(C)]
   struct ProcessInformation {
      process:    Handle,
      thread:     Handle,
      process_id: u32,
      thread_id:  u32,
   }

   const LAUNCHER_ASSET: &str = if cfg!(target_arch = "aarch64") {
      "kittycord-phoenix-windows-aarch64.exe"
   } else {
      "kittycord-phoenix-windows-x86_64.exe"
   };
   const SITE: &str = "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta";
   const PRERELEASE_SITE: &str = "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-prerelease";
   /// The released launchers. Google Safe Browsing flagged the whole site for
   /// serving them unsigned, so GitHub serves them until they are signed.
   const RELEASES: &str = SITE;
   const LOADER_ASSET: &str = if cfg!(target_arch = "aarch64") {
      "phoenix-windows-aarch64.dll"
   } else {
      "phoenix-windows-x86_64.dll"
   };
   /// This loader's key in `version.json`'s `discord_loaders`.
   const PLATFORM: &str = if cfg!(target_arch = "aarch64") {
      "windows-aarch64"
   } else {
      "windows-x86_64"
   };

   const CREATE_SUSPENDED: u32 = 0x4;
   const MEM_COMMIT_RESERVE: u32 = 0x3000;
   const PAGE_READWRITE: u32 = 0x4;

   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn CreateProcessW(
         application: *const u16,
         command_line: *mut u16,
         process_attributes: *const c_void,
         thread_attributes: *const c_void,
         inherit_handles: i32,
         flags: u32,
         environment: *const c_void,
         directory: *const u16,
         startup: *const c_void,
         info: *mut ProcessInformation,
      ) -> i32;
      fn VirtualAllocEx(
         process: Handle,
         address: *const c_void,
         size: usize,
         kind: u32,
         protect: u32,
      ) -> *mut c_void;
      fn WriteProcessMemory(
         process: Handle,
         address: *mut c_void,
         buffer: *const c_void,
         size: usize,
         written: *mut usize,
      ) -> i32;
      fn GetModuleHandleW(name: *const u16) -> Handle;
      fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
      fn LoadLibraryW(name: *const u16) -> Handle;
      fn QueueUserAPC(function: *mut c_void, thread: Handle, data: usize) -> u32;
      fn ResumeThread(thread: Handle) -> u32;
      fn TerminateProcess(process: Handle, code: u32) -> i32;
      fn CloseHandle(handle: Handle) -> i32;
      fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
      fn Process32FirstW(snapshot: Handle, entry: *mut c_void) -> i32;
      fn Process32NextW(snapshot: Handle, entry: *mut c_void) -> i32;
      fn Module32FirstW(snapshot: Handle, entry: *mut c_void) -> i32;
      fn Module32NextW(snapshot: Handle, entry: *mut c_void) -> i32;
      fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> Handle;
      fn QueryFullProcessImageNameW(
         process: Handle,
         flags: u32,
         name: *mut u16,
         size: *mut u32,
      ) -> i32;
      fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
   }

   #[link(name = "advapi32")]
   unsafe extern "system" {
      fn RegDeleteKeyValueW(key: isize, sub_key: *const u16, value: *const u16) -> i32;
   }

   #[link(name = "user32")]
   unsafe extern "system" {
      fn MessageBoxW(window: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
      fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
   }

   /// Where the site serves `version.json` and the loaders. `SUNBIRD_SITE`
   /// points it at a local server for testing; anything else must be https,
   /// since what it serves is loaded into Discord.
   fn site() -> misstep::Result<String> {
      let site = env::var("SUNBIRD_SITE").unwrap_or_else(|_| SITE.to_owned());
      if !site_allowed(&site) {
         misstep::bail!("SUNBIRD_SITE must be https:// or a localhost server, not {site}");
      }
      Ok(site.trim_end_matches('/').to_owned())
   }

   fn site_allowed(site: &str) -> bool {
      site.starts_with("https://")
         || ["http://127.0.0.1", "http://localhost"]
            .iter()
            .any(|local| {
               site
                  .strip_prefix(local)
                  .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            })
   }

   /// Shows `text` in a message box, since the launcher has no console.
   pub fn alert(text: &str) {
      // SAFETY: both strings are NUL-terminated and outlive the call.
      unsafe {
         MessageBoxW(
            ptr::null_mut(),
            wide(text).as_ptr(),
            wide("Kittycord").as_ptr(),
            0x10,
         )
      };
   }

   /// `err` for a person: its outermost context, a sentence saying what
   /// happened and what to do, then the rest as details for a bug report.
   pub fn describe(err: &misstep::Report) -> String {
      let mut contexts = err.contexts().iter().rev();
      let Some(headline) = contexts.next() else {
         return err.to_string();
      };
      let details = contexts
         .map(ToString::to_string)
         .chain(err.chain().map(ToString::to_string))
         .collect::<Vec<_>>()
         .join(": ");
      format!("{headline}\n\nDetails: {details}")
   }

   /// Asks a yes or no question, true for yes.
   fn ask(text: &str) -> bool {
      // `MB_YESNO | MB_ICONQUESTION`, and `IDYES`.
      // SAFETY: both strings are NUL-terminated and outlive the call.
      unsafe {
         MessageBoxW(
            ptr::null_mut(),
            wide(text).as_ptr(),
            wide("Kittycord").as_ptr(),
            0x24,
         ) == 6
      }
   }

   const SNAPSHOT_PROCESSES: u32 = 0x2;
   const SNAPSHOT_MODULES: u32 = 0x8 | 0x10;
   /// `TERMINATE | QUERY_LIMITED_INFORMATION | SYNCHRONIZE`.
   const PROCESS_ACCESS: u32 = 0x0010_1001;

   /// The UTF-16 text in `entry` from byte `at`, up to its NUL.
   fn entry_text(entry: &[u8], at: usize) -> OsString {
      let units: Vec<u16> = entry[at..]
         .as_chunks::<2>()
         .0
         .iter()
         .map(|pair| u16::from_le_bytes(*pair))
         .take_while(|&unit| unit != 0)
         .collect();
      OsString::from_wide(&units)
   }

   /// Every running process of `exe`, opened to end it: Discord's main
   /// process and its helpers. In a channel install that includes an older
   /// build still running, which a second start would hand off to.
   fn running(exe: &Path) -> Vec<(Handle, u32)> {
      let name = exe.file_name().unwrap_or_default();
      let want = exe.as_os_str().to_string_lossy().to_lowercase();
      let channel = |exe: &Path| {
         let root = crate::channel::root(exe.parent()?)?;
         Some(root.as_os_str().to_string_lossy().to_lowercase())
      };
      let want_channel = channel(exe);
      // SAFETY: a process snapshot of the whole system.
      let snapshot = unsafe { CreateToolhelp32Snapshot(SNAPSHOT_PROCESSES, 0) };
      if snapshot as isize == -1 {
         return Vec::new();
      }
      // `PROCESSENTRY32W`: its size first, the pid at 8, the file name at 44.
      let mut entry = [0u64; 71];
      entry[0] = 568;
      let mut found = Vec::new();
      // SAFETY: `entry` is a 568-byte `PROCESSENTRY32W` with its size set.
      let mut more = unsafe { Process32FirstW(snapshot, entry.as_mut_ptr().cast()) } != 0;
      while more {
         let bytes: &[u8] = as_bytes(&entry);
         let pid = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
         if entry_text(bytes, 44).eq_ignore_ascii_case(name) {
            // SAFETY: opens by pid, checked for null below.
            let process = unsafe { OpenProcess(PROCESS_ACCESS, 0, pid) };
            if !process.is_null() {
               let mut path = [0u16; 1024];
               let mut len = u32::try_from(path.len()).unwrap_or(1024);
               // SAFETY: `path` holds `len` units.
               let named = unsafe {
                  QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &raw mut len)
               } != 0;
               let path = String::from_utf16_lossy(&path[..len as usize]).to_lowercase();
               let same = path == want
                  || want_channel.is_some() && channel(Path::new(&path)) == want_channel;
               if named && same {
                  found.push((process, pid));
               } else {
                  // SAFETY: opened above, closed once.
                  unsafe { CloseHandle(process) };
               }
            }
         }
         // SAFETY: as above.
         more = unsafe { Process32NextW(snapshot, entry.as_mut_ptr().cast()) } != 0;
      }
      // SAFETY: the snapshot is closed once.
      unsafe { CloseHandle(snapshot) };
      found
   }

   /// Whether process `pid` has a module named `dll` loaded.
   fn has_module(pid: u32, dll: &OsStr) -> bool {
      // SAFETY: a module snapshot of one process.
      let snapshot = unsafe { CreateToolhelp32Snapshot(SNAPSHOT_MODULES, pid) };
      if snapshot as isize == -1 {
         return false;
      }
      // `MODULEENTRY32W`: its size first, the module name at 48.
      let mut entry = [0u64; 135];
      entry[0] = 1080;
      let mut found = false;
      // SAFETY: `entry` is a 1080-byte `MODULEENTRY32W` with its size set.
      let mut more = unsafe { Module32FirstW(snapshot, entry.as_mut_ptr().cast()) } != 0;
      while more && !found {
         found = entry_text(as_bytes(&entry), 48).eq_ignore_ascii_case(dll);
         // SAFETY: as above.
         more = unsafe { Module32NextW(snapshot, entry.as_mut_ptr().cast()) } != 0;
      }
      // SAFETY: the snapshot is closed once.
      unsafe { CloseHandle(snapshot) };
      found
   }

   const fn as_bytes(words: &[u64]) -> &[u8] {
      // SAFETY: any `u64`s are valid bytes, and the length covers them.
      unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), size_of_val(words)) }
   }

   fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
      text.as_ref().encode_wide().chain([0]).collect()
   }

   fn append_quoted(command: &mut Vec<u16>, arg: &OsStr) {
      const QUOTE: u16 = b'"' as u16;
      const SLASH: u16 = b'\\' as u16;
      command.push(QUOTE);
      let mut slashes = 0;
      for unit in arg.encode_wide() {
         if unit == SLASH {
            slashes += 1;
            continue;
         }
         // Windows treats backslashes before a quote as escapes.
         let count = if unit == QUOTE {
            slashes * 2 + 1
         } else {
            slashes
         };
         command.extend(std::iter::repeat_n(SLASH, count));
         command.push(unit);
         slashes = 0;
      }
      command.extend(std::iter::repeat_n(SLASH, slashes * 2));
      command.push(QUOTE);
   }

   fn check(ok: bool) -> io::Result<()> {
      if ok {
         Ok(())
      } else {
         Err(io::Error::last_os_error())
      }
   }

   /// `--wait-pid <pid>`, which an in-app restart passes so this starts
   /// Discord only once the old one is gone.
   fn wait_pid(
      args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
   ) -> misstep::Result<Option<u32>> {
      if args.next_if(|arg| arg == "--wait-pid").is_none() {
         return Ok(None);
      }
      let pid = args
         .next()
         .and_then(|pid| pid.to_str()?.parse::<u32>().ok())
         .context("--wait-pid needs a process id")?;
      Ok(Some(pid))
   }

   /// Waits up to `timeout` for process `pid` to exit. One already gone, or
   /// one this can't open, doesn't wait.
   fn wait_for_exit(pid: u32, timeout: Duration) {
      const SYNCHRONIZE: u32 = 0x0010_0000;
      // SAFETY: opens by pid, checked for null below.
      let process = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
      if process.is_null() {
         return;
      }
      let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
      // SAFETY: opened with SYNCHRONIZE above, and closed once.
      unsafe {
         WaitForSingleObject(process, millis);
         CloseHandle(process);
      }
   }

   /// Set for the launcher a self-update starts, so it doesn't update again.
   const SELF_UPDATED: &str = "SUNBIRD_SELF_UPDATED";
   /// Picks the update channel like `--channel`.
   const CHANNEL_VAR: &str = "SUNBIRD_CHANNEL";
   /// Picks the Discord install like `--discord`. Discord inherits it, so
   /// every restart through the launcher starts the same install.
   const DISCORD_VAR: &str = "SUNBIRD_DISCORD";

   /// Where the launcher takes Sunbird from, as `crates/runtime/src/update.rs`
   /// names them in `launcher.conf`.
   #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
   enum Channel {
      #[default]
      Stable,
      Prerelease,
   }

   impl Channel {
      fn parse(name: &str) -> Option<Self> {
         match name.trim() {
            "stable" => Some(Self::Stable),
            "prerelease" => Some(Self::Prerelease),
            _ => None,
         }
      }

      const fn name(self) -> &'static str {
         match self {
            Self::Stable => "stable",
            Self::Prerelease => "prerelease",
         }
      }

      /// Where `site` serves this channel's `version.json` and `plugins/`.
      fn base(self, site: &str) -> String {
         match self {
            Self::Stable => site.to_owned(),
            Self::Prerelease if site == SITE => PRERELEASE_SITE.to_owned(),
            Self::Prerelease => format!("{site}/prerelease"),
         }
      }

      /// The channel loader `version` was published on: prerelease builds
      /// carry `-pre.<run>`.
      fn of_version(version: &str) -> Self {
         if version.contains("-pre.") {
            Self::Prerelease
         } else {
            Self::Stable
         }
      }

      /// The last `channel=` line of `conf`; a missing or unknown one is
      /// stable.
      fn from_conf(conf: &str) -> Self {
         conf
            .lines()
            .rev()
            .find_map(|line| {
               let (key, value) = line.split_once('=')?;
               (key.trim() == "channel").then_some(value)
            })
            .and_then(Self::parse)
            .unwrap_or_default()
      }
   }

   /// `--channel <name>`, which comes before the other arguments.
   fn channel_arg(
      args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
   ) -> misstep::Result<Option<Channel>> {
      if args.next_if(|arg| arg == "--channel").is_none() {
         return Ok(None);
      }
      let name = args
         .next()
         .context("--channel needs stable or prerelease")?;
      named_channel(&name.to_string_lossy()).map(Some)
   }

   /// `--discord <dir>`, which comes after `--channel`.
   fn discord_arg(
      args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
   ) -> misstep::Result<Option<PathBuf>> {
      if args.next_if(|arg| arg == "--discord").is_none() {
         return Ok(None);
      }
      let dir = args
         .next()
         .filter(|dir| !dir.is_empty())
         .context("--discord needs the folder Discord Phoenix is installed in")?;
      Ok(Some(PathBuf::from(dir)))
   }

   /// Whether `args` hand the launcher a DLL: a dev run, which installs
   /// nothing, so it starts the saved Discord like the installed launcher.
   fn dev_run(args: &[OsString]) -> bool {
      args
         .iter()
         .take_while(|arg| *arg != "--")
         .any(|arg| is_dll(arg))
   }

   fn is_dll(arg: &OsStr) -> bool {
      Path::new(arg)
         .extension()
         .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
   }

   /// Where the launcher saves the Discord install it starts.
   const DISCORD_FILE: &str = "discord.txt";

   /// The official installer's Discord, when nothing else names one.
   fn default_app(local: &Path) -> PathBuf {
      local.join(r"DiscordPhoenix\app")
   }

   /// The saved Discord install, while it still holds Phoenix.
   fn saved_app(home: &Path) -> Option<PathBuf> {
      let saved = PathBuf::from(fs::read_to_string(home.join(DISCORD_FILE)).ok()?.trim());
      if let Some(app) = crate::discord::app_in(&saved) {
         return Some(app);
      }
      // A saved channel install whose builds can't be listed (Windows lets
      // known files open without list access) stays picked, rather than
      // discovering and launching a different install. Any other saved path
      // without Phoenix falls through to discovery.
      saved.join("Update.exe").is_file().then_some(saved)
   }

   fn save_app(home: &Path, app: &Path) {
      let saved = crate::discord::saved_path(app);
      let _ = fs::create_dir_all(home)
         .and_then(|()| fs::write(home.join(DISCORD_FILE), saved.as_os_str().as_encoded_bytes()));
   }

   /// The folder holding Discord's executable: `--discord`'s, saved when this
   /// run installs Sunbird, else `SUNBIRD_DISCORD`'s, else the saved one
   /// unless this run installs, else the only Phoenix install found or the
   /// one the user picks, which is saved. With none found, the one the user
   /// installs from the `wanted` channel's pins. `None` when the user closed a
   /// picker.
   fn discord_app(
      local: &Path,
      home: &Path,
      asked: Option<PathBuf>,
      installing: bool,
      wanted: Option<Channel>,
   ) -> misstep::Result<Option<PathBuf>> {
      let var = env::var_os(DISCORD_VAR)
         .filter(|dir| !dir.is_empty())
         .map(PathBuf::from);
      let app = if let Some(dir) = asked {
         let app = crate::discord::app_in(&dir);
         if installing && let Some(app) = &app {
            save_app(home, app);
         }
         app.unwrap_or(dir)
      } else if let Some(dir) = var {
         crate::discord::app_in(&dir).unwrap_or(dir)
      } else if let Some(app) = saved_app(home).filter(|_| !installing) {
         app
      } else {
         let mut found = crate::discord::installs(local);
         let picked = match found.len() {
            0 => {
               let app = default_app(local);
               // Never over a Discord already there.
               let missing = crate::discord::client(&app).is_none();
               if missing && install_discord(local, home, channel(local, &app, wanted)?)?.is_none()
               {
                  return Ok(None);
               }
               return Ok(Some(app));
            },
            1 => 0,
            _ => {
               let Some(picked) = pick(&found, &default_app(local)) else {
                  return Ok(None);
               };
               picked
            },
         };
         let app = found.swap_remove(picked);
         save_app(home, &app);
         app
      };
      // The channel install rather than its build, so a restart after
      // Discord's updater added a build starts the newest.
      // SAFETY: the launcher is single-threaded.
      unsafe { env::set_var(DISCORD_VAR, crate::discord::saved_path(&app)) };
      Ok(Some(app))
   }

   /// `TASKDIALOG_BUTTON`, which `commctrl.h` packs to 1 byte.
   #[repr(C, packed)]
   struct TaskButton {
      id:   i32,
      text: *const u16,
   }

   /// `TASKDIALOGCONFIG`, packed like its button.
   #[repr(C, packed)]
   struct TaskConfig {
      size:              u32,
      parent:            Handle,
      instance:          Handle,
      flags:             i32,
      common_buttons:    i32,
      title:             *const u16,
      icon:              *const u16,
      instruction:       *const u16,
      content:           *const u16,
      button_count:      u32,
      buttons:           *const TaskButton,
      default_button:    i32,
      radio_count:       u32,
      radios:            *const TaskButton,
      default_radio:     i32,
      verification:      *const u16,
      expanded:          *const u16,
      expanded_control:  *const u16,
      collapsed_control: *const u16,
      footer_icon:       *const u16,
      footer:            *const u16,
      callback:          Option<TaskCallback>,
      callback_data:     isize,
      width:             u32,
   }

   type TaskDialog =
      unsafe extern "system" fn(*const TaskConfig, *mut i32, *mut i32, *mut i32) -> i32;
   type TaskCallback = unsafe extern "system" fn(Handle, u32, usize, isize, isize) -> i32;

   /// Common Controls 6's `TaskDialogIndirect`, which the launcher's manifest
   /// asks for.
   fn task_dialog() -> Option<TaskDialog> {
      // SAFETY: a NUL-terminated name.
      let comctl = unsafe { LoadLibraryW(wide("comctl32.dll").as_ptr()) };
      if comctl.is_null() {
         return None;
      }
      // SAFETY: a loaded module and a NUL-terminated name.
      let show = unsafe { GetProcAddress(comctl, c"TaskDialogIndirect".as_ptr().cast()) };
      // SAFETY: `TaskDialogIndirect`'s signature in `commctrl.h`.
      (!show.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, TaskDialog>(show) })
   }

   /// A task dialog showing `title`, `instruction` and `content`, which must
   /// outlive it, and nothing else.
   fn task_config(title: &[u16], instruction: &[u16], content: &[u16]) -> TaskConfig {
      TaskConfig {
         size:              size_of::<TaskConfig>().try_into().unwrap_or(u32::MAX),
         parent:            ptr::null_mut(),
         instance:          ptr::null_mut(),
         flags:             0,
         common_buttons:    0,
         title:             title.as_ptr(),
         icon:              ptr::null(),
         instruction:       instruction.as_ptr(),
         content:           content.as_ptr(),
         button_count:      0,
         buttons:           ptr::null(),
         default_button:    0,
         radio_count:       0,
         radios:            ptr::null(),
         default_radio:     0,
         verification:      ptr::null(),
         expanded:          ptr::null(),
         expanded_control:  ptr::null(),
         collapsed_control: ptr::null(),
         footer_icon:       ptr::null(),
         footer:            ptr::null(),
         callback:          None,
         callback_data:     0,
         width:             0,
      }
   }

   /// Asks which of several Discord installs to start, by index. `None` when
   /// the user cancels. Without the task dialog it takes `default`, the
   /// official installer's, when found, else the first, and says so.
   fn pick(apps: &[PathBuf], default: &Path) -> Option<usize> {
      let labels: Vec<String> = apps
         .iter()
         .map(|app| {
            let version = crate::discord::phoenix(app)
               .and_then(|exe| crate::discord::version(&exe))
               .unwrap_or_else(|| "of an unknown version".to_owned());
            format!("Discord {version}\n{}", app.display())
         })
         .collect();
      let picked = command_links(
         "Which Discord should Kittycord start?",
         "Kittycord found more than one Discord Phoenix install and starts the one you pick from \
          now on. Run the Kittycord installer again to switch.",
         &labels,
      );
      match picked {
         Choice::Picked(index) => Some(index),
         Choice::Declined => None,
         Choice::NoDialog => {
            let index = apps.iter().position(|app| app == default).unwrap_or(0);
            alert(&format!(
               "Kittycord found {} Discord Phoenix installs and starts the one in {}.\n\nRun the \
                Kittycord installer with --discord <folder> to start another.",
               apps.len(),
               apps[index].display()
            ));
            Some(index)
         },
      }
   }

   /// What the user did with the picker.
   enum Choice {
      Picked(usize),
      Declined,
      NoDialog,
   }

   /// A task dialog with one command link per label, the first the default,
   /// and Cancel.
   fn command_links(instruction: &str, content: &str, labels: &[String]) -> Choice {
      /// The first button's id; Cancel is 2.
      const FIRST: i32 = 100;
      let Some(show) = task_dialog() else {
         return Choice::NoDialog;
      };
      let texts: Vec<Vec<u16>> = labels.iter().map(wide).collect();
      let buttons: Vec<TaskButton> = texts
         .iter()
         .zip(FIRST..)
         .map(|(text, id)| TaskButton { id, text: text.as_ptr() })
         .collect();
      let (title, instruction, content) = (wide("Kittycord"), wide(instruction), wide(content));
      let config = TaskConfig {
         // `TDF_ALLOW_DIALOG_CANCELLATION | TDF_USE_COMMAND_LINKS`.
         flags: 0x18,
         // `TDCBF_CANCEL_BUTTON`.
         common_buttons: 0x8,
         button_count: buttons.len().try_into().unwrap_or(0),
         buttons: buttons.as_ptr(),
         default_button: FIRST,
         ..task_config(&title, &instruction, &content)
      };
      let mut chosen = 0;
      // SAFETY: the config's strings and buttons outlive the call, and the
      // outputs left null are optional.
      let result =
         unsafe { show(&raw const config, &raw mut chosen, ptr::null_mut(), ptr::null_mut()) };
      if result < 0 {
         return Choice::NoDialog;
      }
      usize::try_from(chosen - FIRST)
         .ok()
         .filter(|&index| index < labels.len())
         .map_or(Choice::Declined, Choice::Picked)
   }

   /// What the progress dialog's callback reads.
   struct Watch<'a> {
      progress: &'a crate::install::Progress,
      finished: &'a AtomicBool,
      /// Set when the callback closed the dialog because the work finished.
      closed:   AtomicBool,
   }

   /// Runs `work` on another thread under a task dialog with a progress bar
   /// and Cancel. `None` when the user canceled, which `work` sees in its
   /// `Progress`. Without the task dialog it waits for `work` unseen.
   fn progress<T: Send>(
      instruction: &str,
      work: impl FnOnce(&crate::install::Progress) -> misstep::Result<T> + Send,
   ) -> Option<misstep::Result<T>> {
      let state = crate::install::Progress::default();
      let finished = AtomicBool::new(false);
      thread::scope(|scope| {
         let worker = scope.spawn(|| {
            let result = work(&state);
            finished.store(true, Ordering::Release);
            result
         });
         let watch = Watch {
            progress: &state,
            finished: &finished,
            closed:   AtomicBool::new(false),
         };
         let canceled = show_progress(instruction, &watch) && !watch.closed.load(Ordering::Acquire);
         if canceled {
            state.cancel.store(true, Ordering::Relaxed);
         }
         let result = worker
            .join()
            .unwrap_or_else(|_| Err(misstep::report!("the install stopped unexpectedly")));
         (!canceled).then_some(result)
      })
   }

   /// Shows the progress dialog until the user cancels or `watch` finishes,
   /// false without the task dialog.
   fn show_progress(instruction: &str, watch: &Watch<'_>) -> bool {
      let Some(show) = task_dialog() else {
         return false;
      };
      let (title, instruction) = (wide("Kittycord"), wide(instruction));
      // As wide as the lines that replace it, which keep its size.
      let content = wide("Asking Discord's servers for the package...");
      let config = TaskConfig {
         // `TDF_ALLOW_DIALOG_CANCELLATION | TDF_SHOW_PROGRESS_BAR |
         // TDF_CALLBACK_TIMER`.
         flags: 0xA08,
         // `TDCBF_CANCEL_BUTTON`.
         common_buttons: 0x8,
         callback: Some(on_progress),
         callback_data: ptr::from_ref(watch) as isize,
         ..task_config(&title, &instruction, &content)
      };
      // SAFETY: the config's strings and `watch` outlive the call, which
      // returns once the dialog is closed, and the outputs left null are
      // optional.
      unsafe {
         show(
            &raw const config,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
         ) >= 0
      }
   }

   /// Keeps the progress dialog in step with its `Watch`, about five times a
   /// second, and closes it once the work finished.
   unsafe extern "system" fn on_progress(
      window: Handle,
      note: u32,
      _: usize,
      _: isize,
      data: isize,
   ) -> i32 {
      const TDN_CREATED: u32 = 0;
      const TDN_TIMER: u32 = 4;
      const TDM_CLICK_BUTTON: u32 = 0x400 + 102;
      const TDM_SET_PROGRESS_BAR_RANGE: u32 = 0x400 + 105;
      const TDM_SET_PROGRESS_BAR_POS: u32 = 0x400 + 106;
      const TDM_UPDATE_ELEMENT_TEXT: u32 = 0x400 + 114;
      const IDCANCEL: usize = 2;
      // SAFETY: `show_progress` passes a `Watch` that outlives the dialog.
      let watch = unsafe { &*(data as *const Watch<'_>) };
      match note {
         // SAFETY: the dialog's window, on its own thread. The range is
         // `MAKELPARAM(0, 1000)`.
         TDN_CREATED => unsafe {
            SendMessageW(window, TDM_SET_PROGRESS_BAR_RANGE, 0, 1000 << 16);
         },
         TDN_TIMER => {
            let progress = watch.progress;
            let text = progress
               .text
               .lock()
               .unwrap_or_else(std::sync::PoisonError::into_inner)
               .clone();
            let permille = progress.permille.load(Ordering::Relaxed) as usize;
            // SAFETY: the dialog's window, on its own thread, and a
            // NUL-terminated text that outlives the call.
            unsafe {
               SendMessageW(window, TDM_SET_PROGRESS_BAR_POS, permille, 0);
               if !text.is_empty() {
                  SendMessageW(
                     window,
                     TDM_UPDATE_ELEMENT_TEXT,
                     0,
                     wide(&text).as_ptr() as isize,
                  );
               }
            }
            if watch.finished.load(Ordering::Acquire) {
               watch.closed.store(true, Ordering::Release);
               // SAFETY: as above.
               unsafe { SendMessageW(window, TDM_CLICK_BUTTON, IDCANCEL, 0) };
            }
         },
         _ => {},
      }
      0
   }

   /// Whether a self-update started this launcher, and the channel
   /// `SUNBIRD_CHANNEL` asks for. Both are removed, so Discord and the
   /// launcher an in-app restart starts don't inherit them: that restart
   /// follows a channel switched in Sunbird's settings since.
   fn take_env() -> (bool, Option<String>) {
      let self_updated = env::var_os(SELF_UPDATED).is_some();
      let channel = env::var(CHANNEL_VAR).ok().filter(|name| !name.is_empty());
      // SAFETY: the launcher is single-threaded.
      unsafe {
         env::remove_var(SELF_UPDATED);
         env::remove_var(CHANNEL_VAR);
      }
      (self_updated, channel)
   }

   /// The channel `--channel`, or else `var`, asks for, if any.
   fn asked_channel(
      args: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
      var: Option<&str>,
   ) -> misstep::Result<Option<Channel>> {
      if let Some(channel) = channel_arg(args)? {
         return Ok(Some(channel));
      }
      var.map(named_channel).transpose()
   }

   fn named_channel(name: &str) -> misstep::Result<Channel> {
      Channel::parse(name).with_context(|| {
         format!("There is no Kittycord channel named {name:?}. Use stable or prerelease.")
      })
   }

   /// `launcher.conf` in Sunbird's home beside `app`'s data, which its
   /// settings write (`crates/runtime-desktop/src/config.rs`).
   fn conf_path(local: &Path, app: &Path) -> PathBuf {
      crate::discord::data_dir(local, app)
         .join("sunbird")
         .join("launcher.conf")
   }

   /// The channel to update from: the one asked for, saved first so
   /// Sunbird's settings and later starts follow it, or the saved one.
   fn channel(local: &Path, app: &Path, asked: Option<Channel>) -> misstep::Result<Channel> {
      let path = conf_path(local, app);
      let conf = match fs::read_to_string(&path) {
         Ok(conf) => conf,
         Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
         // Saving would drop the file's other settings unseen.
         Err(err) if asked.is_some() => {
            misstep::bail!("Kittycord couldn't read {}: {err}", path.display());
         },
         Err(_) => return Ok(Channel::default()),
      };
      let Some(asked) = asked else {
         return Ok(Channel::from_conf(&conf));
      };
      // Without a line it is stable, so going back needs no file.
      if Channel::from_conf(&conf) != asked {
         let fresh = path.with_extension("conf.launcher");
         fs::create_dir_all(path.parent().unwrap_or(local))
            .and_then(|()| fs::write(&fresh, with_channel(&conf, asked)))
            .and_then(|()| fs::rename(&fresh, &path))
            .with_context(|| format!("Kittycord couldn't save its channel in {}.", path.display()))?;
      }
      Ok(asked)
   }

   /// `conf` with its `channel=` lines replaced by one for `channel`.
   fn with_channel(conf: &str, channel: Channel) -> String {
      let mut text = String::new();
      for line in conf.lines() {
         if line
            .split_once('=')
            .is_none_or(|(key, _)| key.trim() != "channel")
         {
            text.push_str(line);
            text.push('\n');
         }
      }
      text.push_str("channel=");
      text.push_str(channel.name());
      text.push('\n');
      text
   }

   #[expect(
      clippy::too_many_lines,
      reason = "the launcher's start, each flag in order"
   )]
   pub fn run() -> misstep::Result<()> {
      let local = env::var_os("LOCALAPPDATA")
         .filter(|dir| !dir.is_empty())
         .map(PathBuf::from)
         .context("Windows didn't say where your AppData folder is (LOCALAPPDATA is unset).")?;
      let home = local.join("Kittycord").join("phoenix");
      let (self_updated, channel_var) = take_env();
      let mut args = env::args_os().skip(1).peekable();
      if let Some(pid) = wait_pid(&mut args)? {
         wait_for_exit(pid, Duration::from_secs(15));
      }
      let asked = asked_channel(&mut args, channel_var.as_deref())?;
      let asked_app = discord_arg(&mut args)?;
      if args.peek().is_some_and(|arg| arg == "--uninstall") {
         uninstall(&local, &home, asked_app.as_deref());
         return Ok(());
      }
      if args.peek().is_some_and(|arg| arg == "--install-discord") {
         return reinstall_discord(&local, &home, asked);
      }
      let args: Vec<OsString> = args.collect();
      let installing =
         !dev_run(&args) && !same_file(&env::current_exe()?, &home.join("kittycord-phoenix.exe"));
      let mut args = args.into_iter().peekable();
      let Some(app) = discord_app(&local, &home, asked_app, installing, asked)? else {
         return Ok(());
      };
      let mut no_runtime = false;
      while args
         .next_if(|arg| arg == "--no-runtime" || arg == "--gate-only")
         .is_some()
      {
         no_runtime = true;
      }
      let exe = phoenix_exe(&app)?;
      let explicit = args.next_if(|arg| is_dll(arg));
      while args
         .next_if(|arg| arg == "--no-runtime" || arg == "--gate-only")
         .is_some()
      {
         no_runtime = true;
      }
      let launcher = if explicit.is_some() {
         env::current_exe()?
      } else {
         home.join("kittycord-phoenix.exe")
      };
      let dll = if let Some(path) = &explicit {
         PathBuf::from(path)
      } else if let Some(dll) = install(&local, &home, &app, self_updated, asked)? {
         dll
      } else {
         return Ok(());
      };
      let dll = dll
         .canonicalize()
         .context("Kittycord couldn't find its phoenix.dll. Open Kittycord again to download it.")?;
      args.next_if(|arg| arg == "--");
      let args: Vec<OsString> = args.collect();

      // A second Discord hands off to the running one and exits, so Sunbird
      // would never run in the Discord the user sees.
      let open = running(&exe);
      if !open.is_empty() {
         let dll_name = dll.file_name().unwrap_or_default();
         let with_sunbird = open.iter().any(|&(_, pid)| has_module(pid, dll_name));
         let restart = if no_runtime {
            ask(
               "Discord is already running.\n\nRestart it without the Kittycord plugin runtime? A \
                call you are in will end.",
            )
         } else {
            !with_sunbird
               && ask(
                  "Discord is already running without Kittycord.\n\nRestart it with Kittycord? A call \
                   you are in will end.",
               )
         };
         for &(process, _) in &open {
            if restart {
               // SAFETY: opened with TERMINATE by `running`.
               unsafe { TerminateProcess(process, 0) };
            }
         }
         for (process, _) in open {
            if restart {
               // SAFETY: opened with SYNCHRONIZE by `running`.
               unsafe { WaitForSingleObject(process, 5000) };
            }
            // SAFETY: opened by `running`, closed once.
            unsafe { CloseHandle(process) };
         }
         if !restart {
            // Brings the running Discord forward, or leaves it as the user chose.
            if with_sunbird {
               Command::new(&exe).args(&args).current_dir(&app).spawn()?;
            }
            return Ok(());
         }
      }

      if let Err(err) = crate::discord::apply(&home, &app) {
         alert(&format!("{err:#}"));
      }
      // An update may have renamed the executable.
      let exe = crate::discord::client(&app).unwrap_or(exe);
      set_restart_env(&launcher, explicit.as_ref().map(|_| dll.as_path()), no_runtime);
      launch(&exe, &app, &dll, &args).context(
         "Kittycord couldn't start Discord. If an antivirus blocked it, allow Kittycord and open it \
          again.",
      )
   }

   /// `--install-discord`: installs the build the user picks in place of the
   /// official installer's Discord, without starting it.
   fn reinstall_discord(local: &Path, home: &Path, asked: Option<Channel>) -> misstep::Result<()> {
      let app = default_app(local);
      if let Some(version) = install_discord(local, home, channel(local, &app, asked)?)? {
         alert(&format!(
            "Discord {version} is installed in {}.",
            app.display()
         ));
      }
      Ok(())
   }

   /// Installs the Discord Phoenix build the user picks into the official
   /// installer's folder, in place of any there, and saves it as the one to
   /// start. Discord's data beside it stays. The installed version, `None`
   /// when the user canceled.
   fn install_discord(
      local: &Path,
      home: &Path,
      channel: Channel,
   ) -> misstep::Result<Option<String>> {
      let app = default_app(local);
      let installed = crate::discord::phoenix(&app).and_then(|exe| crate::discord::version(&exe));
      let pins = site()
         .ok()
         .map(|root| format!("{}/discord.json", channel.base(&root)));
      let builds = crate::install::builds(pins.as_deref(), PLATFORM);
      let Some(first) = builds.first() else {
         misstep::bail!(
            "Kittycord couldn't list Discord's builds, so Discord wasn't installed.\n\nCheck your \
             internet connection, then open Kittycord again."
         );
      };
      let labels: Vec<String> = builds
         .iter()
         .map(|build| build_label(build, installed.as_deref()))
         .collect();
      let content = installed.as_ref().map_or_else(
         || {
            format!(
               "Discord Phoenix isn't installed. Kittycord downloads the build you pick from \
                Discord's servers into {}.",
               app.display()
            )
         },
         |version| {
            format!(
               "This replaces Discord {version} in {}. Your login and settings stay.",
               app.display()
            )
         },
      );
      let picked = match command_links("Which Discord should Kittycord install?", &content, &labels) {
         Choice::Picked(index) => index,
         Choice::Declined => return Ok(None),
         Choice::NoDialog => {
            let version = &first.package.version;
            if !ask(&format!(
               "Install Discord {version} into {}?",
               app.display()
            )) {
               return Ok(None);
            }
            0
         },
      };
      let package = &builds[picked].package;
      let version = &package.version;
      let work = app.with_file_name("app.kittycord-install");
      let staged = progress(&format!("Installing Discord {version}"), |progress| {
         crate::install::stage(package, &work, progress)
      });
      let placed = match staged {
         None => Ok(false),
         Some(Err(err)) => {
            Err(err.context(format!(
               "Kittycord couldn't download Discord {version}.\n\nCheck your internet connection, \
                then open Kittycord again."
            )))
         },
         Some(Ok(staged)) => {
            (|| -> misstep::Result<bool> {
               crate::install::replace(&staged, &app, &work.join("old")).with_context(|| {
                  format!(
                     "Kittycord couldn't put Discord {version} in {}. Quit Discord, then try again.",
                     app.display()
                  )
               })?;
               Ok(true)
            })()
         },
      };
      let _ = fs::remove_dir_all(&work);
      if !placed? {
         return Ok(None);
      }
      // What Sunbird staged for the Discord this replaced.
      let _ = fs::remove_dir_all(home.join("discord"));
      save_app(home, &app);
      if installed.is_some()
         && let Err(err) = crate::discord::carry_login()
      {
         alert(&format!("{err:#}"));
      }
      Ok(Some(version.clone()))
   }

   /// A command link for `build`: its version, then why it is offered.
   fn build_label(build: &crate::install::Build, installed: Option<&str>) -> String {
      let version = &build.package.version;
      let (mut title, note) = match build.source {
         crate::install::Source::Pinned => {
            let size = build.package.size.map_or_else(String::new, |size| {
               format!(", a {} MB download", size >> 20)
            });
            (
               format!("Discord {version} (recommended)"),
               format!("The build Kittycord is tested with{size}"),
            )
         },
         crate::install::Source::Latest(channel) => {
            (
               format!("Discord {version}"),
               format!("The newest build on Discord's {channel} channel"),
            )
         },
      };
      if installed == Some(version.as_str()) {
         title.push_str(", installed");
      }
      format!("{title}\n{note}")
   }

   /// Phoenix's executable in `app`, or why there is none.
   fn phoenix_exe(app: &Path) -> misstep::Result<PathBuf> {
      if let Some(exe) = crate::discord::phoenix(app) {
         return Ok(exe);
      }
      if crate::discord::client(app).is_some() {
         misstep::bail!(
            "{} holds the Electron Discord app. Kittycord runs on Discord Phoenix only.",
            app.display()
         );
      }
      misstep::bail!(
         "Discord Phoenix is not installed in {}. Install it first, then open Kittycord again.",
         app.display()
      );
   }

   fn set_restart_env(launcher: &Path, explicit_dll: Option<&Path>, no_runtime: bool) {
      let mut restart_args = Vec::new();
      if no_runtime {
         restart_args.extend("--no-runtime ".encode_utf16());
      }
      if let Some(dll) = explicit_dll {
         append_quoted(&mut restart_args, dll.as_os_str());
         restart_args.push(u16::from(b' '));
      }
      restart_args.extend("--".encode_utf16());
      // SAFETY: the launcher is single-threaded. Discord and its restart helper
      // inherit these settings with the rest of the environment.
      unsafe {
         env::set_var("SUNBIRD_RESTART_EXE", launcher);
         env::set_var("SUNBIRD_RESTART_ARGS", OsString::from_wide(&restart_args));
         if no_runtime {
            env::set_var("SUNBIRD_GATE_ONLY", "1");
         }
      }
   }

   fn launch(
      exe: &Path,
      app: &Path,
      dll: &Path,
      args: &[OsString],
   ) -> misstep::Result<()> {
      let mut command = Vec::new();
      append_quoted(&mut command, exe.as_os_str());
      for arg in args {
         command.push(u16::from(b' '));
         append_quoted(&mut command, arg);
      }
      command.push(0);

      // STARTUPINFOW is 104 bytes on x64 and only `cb` must be set.
      let mut startup = [0u64; 13];
      startup[0] = 104;
      let mut info = ProcessInformation {
         process:    ptr::null_mut(),
         thread:     ptr::null_mut(),
         process_id: 0,
         thread_id:  0,
      };
      // SAFETY: every pointer is valid for the call and the strings are
      // NUL-terminated.
      check(unsafe {
         CreateProcessW(
            wide(exe).as_ptr(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_SUSPENDED,
            ptr::null(),
            wide(app).as_ptr(),
            startup.as_ptr().cast(),
            &raw mut info,
         ) != 0
      })?;

      let queued = queue_load(&info, &wide(dll));
      if queued.is_err() {
         // SAFETY: `info.process` is the suspended child created above.
         unsafe { TerminateProcess(info.process, 1) };
      } else {
         // SAFETY: `info.thread` is the child's suspended main thread.
         unsafe { ResumeThread(info.thread) };
      }
      // SAFETY: both handles came from CreateProcessW and are closed once.
      unsafe {
         CloseHandle(info.thread);
         CloseHandle(info.process);
      }
      queued?;
      println!(
         "started Discord (pid {}) with {}",
         info.process_id,
         dll.display()
      );
      Ok(())
   }

   /// Copies `dll` into the child and queues `LoadLibraryW` on its main
   /// thread. kernel32 sits at the same address in every process of a boot.
   fn queue_load(info: &ProcessInformation, dll: &[u16]) -> io::Result<()> {
      let size = size_of_val(dll);
      // SAFETY: `info.process` is a live process handle with full access.
      let remote = unsafe {
         VirtualAllocEx(
            info.process,
            ptr::null(),
            size,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
         )
      };
      check(!remote.is_null())?;
      // SAFETY: `remote` holds `size` bytes and `dll` is `size` bytes long.
      check(unsafe {
         WriteProcessMemory(
            info.process,
            remote,
            dll.as_ptr().cast(),
            size,
            ptr::null_mut(),
         ) != 0
      })?;
      // SAFETY: kernel32 is always loaded and the names are NUL-terminated.
      let load = unsafe {
         GetProcAddress(
            GetModuleHandleW(wide("kernel32.dll").as_ptr()),
            c"LoadLibraryW".as_ptr().cast(),
         )
      };
      check(!load.is_null())?;
      // SAFETY: LoadLibraryW takes one pointer argument, as an APC does.
      check(unsafe { QueueUserAPC(load, info.thread, remote as usize) } != 0)
   }

   /// Copies this launcher into `home`, adds its shortcuts once, and brings
   /// the launcher and `phoenix.dll` up to the site's versions. A failed
   /// update keeps what is already there, so Sunbird still starts offline.
   /// `None` when a newer launcher took over the start. A loader from another
   /// channel than the one `asked` or saved is replaced even with updates off,
   /// and a Discord build in `app` the newest loader no longer runs on gets
   /// the one the site keeps for it. One older than the channel's pin keeps
   /// a loader that downloads that pin until it is staged.
   fn install(
      local: &Path,
      home: &Path,
      app: &Path,
      self_updated: bool,
      asked: Option<Channel>,
   ) -> misstep::Result<Option<PathBuf>> {
      let channel = channel(local, app, asked)?;
      fs::create_dir_all(home)?;
      let launcher = home.join("kittycord-phoenix.exe");
      // What the last self-update moved aside, once that launcher exited.
      let _ = fs::remove_file(home.join("kittycord-phoenix.exe.old"));
      let me = env::current_exe()?;
      let copied = !same_file(&me, &launcher);
      if copied {
         fs::copy(&me, &launcher).with_context(|| {
            format!("Kittycord couldn't install itself into {}.", home.display())
         })?;
         // Missing shortcuts never stop Discord from starting, and a shortcut
         // the user deleted stays deleted until they run the installer again.
         let _ = crate::shortcuts::sync(app, &launcher, false);
      }
      // Discord's own shortcuts start it at the access gate while this fails.
      // Routed shortcuts start the saved install, so only its are routed.
      if saved_app(home).as_deref() == Some(app) {
         let _ = crate::shortcuts::route(app, &launcher);
      }
      let dll = home.join("phoenix.dll");
      let auto = auto_update(local, app);
      let installed = fs::read_to_string(home.join("version.txt")).unwrap_or_default();
      let switching = Channel::of_version(installed.trim()) != channel;
      // A missing DLL is always downloaded, whatever the setting says.
      if dll.is_file() && !auto && !switching {
         return Ok(Some(dll));
      }
      let updated = site().and_then(|root| {
         let site = channel.base(&root);
         let manifest =
            crate::http::text(&format!("{site}/version.json"), Duration::from_secs(10))?;
         // A failed self-update never stops Discord from starting with this
         // launcher.
         if auto
            && !self_updated
            && let Some(expected) = listed_crc(&manifest, LAUNCHER_ASSET)
            && self_update(&site, &launcher, expected).unwrap_or(false)
         {
            return Ok(false);
         }
         let build = crate::discord::effective(home, app);
         let mapped = build
            .as_deref()
            .and_then(|build| crate::loaders::mapped(&manifest, build, PLATFORM));
         let source = if let Some(old) = mapped {
            // Both channels' site keeps it at its root.
            Source {
               url:     format!("{root}/loaders/{}/{LOADER_ASSET}", old.release),
               version: old.version,
               crc:     old.crc,
            }
         } else {
            let version = loader_version(&manifest).context("version.json has no loader")?;
            // A channel install is never staged into, so holding for its pin
            // would keep the old loader until Discord's own updater catches up.
            if !switching
               && installed.trim() != version
               && crate::channel::root(app).is_none()
               && fetches_discord(&dll)
               && let Some(pin) = waiting_for(&site, build.as_deref())
            {
               println!("keeping {} until Discord {pin} is staged", installed.trim());
               return Ok(true);
            }
            Source {
               url: format!("{site}/{LOADER_ASSET}"),
               version,
               crc: listed_crc(&manifest, LOADER_ASSET)
                  .context("version.json lists no CRC-32 for the loader")?,
            }
         };
         update(&source, home, &dll).map(|()| true)
      });
      match updated {
         Ok(false) => Ok(None),
         Err(err) if !dll.is_file() => {
            Err(err.context(
               "Kittycord couldn't download its files, so Discord wasn't started.\n\nCheck your \
                internet connection, then open Kittycord again. A Wi-Fi sign-in page or an \
                antivirus can also block the download.",
            ))
         },
         _ => Ok(Some(dll)),
      }
   }

   /// The Discord build `site`'s newest loader is released with, when
   /// `build`, the one this start runs, is older. Sunbird downloads that build
   /// in the background (`runtime-desktop/src/discord_update.rs`), and the
   /// start that installs it brings the loader too, so a new loader never runs
   /// on the Discord its release replaced. `None` offline or without a pin,
   /// which takes the newest loader as before.
   fn waiting_for(site: &str, build: Option<&str>) -> Option<String> {
      let build = build?;
      let pins = crate::http::text(&format!("{site}/discord.json"), Duration::from_secs(10)).ok()?;
      let pin = crate::loaders::pinned(&pins, PLATFORM)?;
      crate::loaders::older(build, pin).then(|| pin.to_owned())
   }

   /// Whether `dll` is a loader that downloads the pinned Discord by itself
   /// (`runtime-desktop/src/discord_update.rs`), and so may be kept until it
   /// has. An older one asks only once, so keeping it after that answer would
   /// never update Sunbird again.
   fn fetches_discord(dll: &Path) -> bool {
      const MARK: &[u8] = b"sunbird-fetches-discord;";
      fs::read(dll).is_ok_and(|bytes| bytes.windows(MARK.len()).any(|window| window == MARK))
   }

   /// Replaces `launcher` with the site's when its CRC-32 is not `expected`,
   /// and starts the new one with this one's arguments. True once it runs.
   fn self_update(site: &str, launcher: &Path, expected: u32) -> misstep::Result<bool> {
      if crc32fast::hash(&fs::read(launcher)?) == expected {
         return Ok(false);
      }
      let fresh = launcher.with_file_name(format!("kittycord-phoenix.exe.{}.new", std::process::id()));
      // A local test site serves its own launcher.
      let url = if site == SITE {
         format!("{RELEASES}/{LAUNCHER_ASSET}")
      } else {
         format!("{site}/{LAUNCHER_ASSET}")
      };
      let installed = crate::http::download(&url, &fresh, Duration::from_secs(60)).and_then(|()| {
         if !is_launcher(&fs::read(&fresh)?, expected) {
            misstep::bail!("the downloaded kittycord-phoenix.exe is not the one version.json lists");
         }
         Ok(replace(launcher, &fresh)?)
      });
      if installed.is_err() {
         let _ = fs::remove_file(&fresh);
      }
      installed?;
      Command::new(launcher)
         .args(env::args_os().skip(1))
         .env(SELF_UPDATED, "1")
         .spawn()?;
      Ok(true)
   }

   /// Whether `bytes` are a PE image with CRC-32 `expected`.
   fn is_launcher(bytes: &[u8], expected: u32) -> bool {
      bytes.starts_with(b"MZ") && crc32fast::hash(bytes) == expected
   }

   /// The CRC-32 `version.json` lists for `file`, in `launcher_crcs` or
   /// `loader_crcs`.
   fn listed_crc(manifest: &str, file: &str) -> Option<u32> {
      let key = format!("\"{file}\"");
      let rest = manifest[manifest.find(&key)? + key.len()..]
         .trim_start()
         .strip_prefix(':')?
         .trim_start();
      let end = rest
         .find(|c: char| !c.is_ascii_digit())
         .unwrap_or(rest.len());
      rest[..end].parse().ok()
   }

   /// Puts `fresh` in place of `dest`. Windows lets a running launcher or a
   /// mapped DLL be renamed but not overwritten, so `dest` moves aside to
   /// `.old`, and back when `fresh` can't take its place.
   fn replace(dest: &Path, fresh: &Path) -> io::Result<()> {
      let mut old = dest.as_os_str().to_owned();
      old.push(".old");
      let old = PathBuf::from(old);
      let _ = fs::remove_file(&old);
      let moved = dest.is_file();
      if moved {
         fs::rename(dest, &old)?;
      }
      if let Err(err) = fs::rename(fresh, dest) {
         if moved {
            let _ = fs::rename(&old, dest);
         }
         return Err(err);
      }
      // Fails while the old copy still runs; the next start removes it.
      let _ = fs::remove_file(&old);
      Ok(())
   }

   /// Whether `launcher.conf`, which Sunbird's settings write into its home
   /// (`crates/runtime-desktop/src/config.rs`), leaves updates on.
   fn auto_update(local: &Path, app: &Path) -> bool {
      fs::read_to_string(conf_path(local, app)).map_or(true, |text| auto_update_in(&text))
   }

   fn auto_update_in(conf: &str) -> bool {
      !conf.lines().any(|line| {
         line
            .split_once('=')
            .is_some_and(|(key, value)| key.trim() == "auto_update" && value.trim() == "false")
      })
   }

   fn same_file(a: &Path, b: &Path) -> bool {
      a.canonicalize()
         .ok()
         .zip(b.canonicalize().ok())
         .is_some_and(|(a, b)| a == b)
   }

   /// The loader this start wants: the site's newest, or the one it keeps for
   /// a Discord build the newest no longer runs on.
   struct Source<'a> {
      url:     String,
      version: &'a str,
      crc:     u32,
   }

   /// Downloads `phoenix.dll` when the wanted loader's version differs from
   /// the one recorded beside it. A running Discord keeps the old DLL mapped,
   /// which Windows lets us rename but not overwrite.
   fn update(source: &Source<'_>, home: &Path, dll: &Path) -> misstep::Result<()> {
      let version = source.version;
      let stamp = home.join("version.txt");
      if dll.is_file() && fs::read_to_string(&stamp).is_ok_and(|have| have.trim() == version) {
         return Ok(());
      }
      let expected = source.crc;
      // Per process, so a second launch mid-download writes its own file.
      let fresh = home.join(format!("phoenix.dll.{}.new", std::process::id()));
      // Discord waits on this download. With a DLL to fall back on, a slow one
      // gives up sooner; a first install has nothing else, so it keeps trying.
      let attempts = if dll.is_file() { 1 } else { 3 };
      let url = &source.url;
      let mut downloaded = crate::http::download(url, &fresh, Duration::from_secs(60));
      for _ in 1..attempts {
         if downloaded.is_ok() {
            break;
         }
         thread::sleep(Duration::from_secs(2));
         downloaded = crate::http::download(url, &fresh, Duration::from_secs(60));
      }
      if let Err(err) = downloaded {
         let _ = fs::remove_file(&fresh);
         return Err(err);
      }
      // A captive portal, a wrong deploy or a cut-off transfer still writes
      // its body here, and Discord then can't load it and shows the access
      // gate with no error.
      if !fs::read(&fresh).is_ok_and(|bytes| is_loader(&bytes, expected)) {
         let _ = fs::remove_file(&fresh);
         misstep::bail!("the downloaded phoenix.dll doesn't match the one version.json lists");
      }
      if let Err(install) = replace(dll, &fresh) {
         // A failed swap must not leave Sunbird without a DLL: the one moved
         // aside went back into place, and this launch carries on with it.
         let _ = fs::remove_file(&fresh);
         if dll.is_file() {
            return Ok(());
         }
         misstep::bail!("installing phoenix.dll failed: {install}");
      }
      fs::write(stamp, version)?;
      Ok(())
   }

   /// Whether `bytes` are a PE image with CRC-32 `expected`, carrying the
   /// version marker every loader is built with (`crates/runtime/src/update.rs`).
   fn is_loader(bytes: &[u8], expected: u32) -> bool {
      is_launcher(bytes, expected)
         && bytes
            .windows(16)
            .any(|window| window == b"phoenix-version:")
   }

   /// `"loader": "<version>"` from `version.json`.
   fn loader_version(manifest: &str) -> Option<&str> {
      let rest = &manifest[manifest.find("\"loader\"")? + 8..];
      let rest = &rest[rest.find('"')? + 1..];
      rest.get(..rest.find('"')?)
   }

   /// Removes the shortcuts and `home`. Files a running Discord or launcher
   /// still holds stay until they exit, and the user is told so. Discord's
   /// shortcuts go back to the install `asked` names, else the saved one,
   /// else the official installer's.
   fn uninstall(local: &Path, home: &Path, asked: Option<&Path>) {
      /// `HKEY_CURRENT_USER`, a sign-extended predefined handle.
      const HKEY_CURRENT_USER: isize = 0x8000_0001_u32.cast_signed() as isize;
      let app = asked
         .and_then(crate::discord::app_in)
         .or_else(|| saved_app(home))
         .unwrap_or_else(|| default_app(local));
      let _ = crate::shortcuts::sync(&app, &home.join("kittycord-phoenix.exe"), true);
      // SAFETY: both strings are NUL-terminated and outlive the call. A
      // value that isn't there is not an error worth reporting.
      unsafe {
         RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Run").as_ptr(),
            wide("Kittycord Phoenix").as_ptr(),
         );
      }
      match fs::remove_dir_all(home) {
         Err(err) if err.kind() != io::ErrorKind::NotFound => {
            alert(&format!(
               "The shortcuts are removed, but {} could not be deleted ({err}). Quit Discord and \
                delete it.",
               home.display()
            ));
         },
         _ => alert("Kittycord is uninstalled. Discord itself was not changed."),
      }
   }

   #[cfg(test)]
   mod tests {
      #[test]
      fn quotes_windows_arguments_for_restart() {
         for (arg, quoted) in [
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
         ] {
            let mut command = Vec::new();
            super::append_quoted(&mut command, arg.as_ref());
            assert_eq!(String::from_utf16(&command).unwrap(), quoted);
         }
      }

      #[test]
      fn reads_the_loader_version() {
         let manifest = "{\n  \"loader\": \"2026.11.23.2353-b51d77c\",\n  \"plugins\": {}\n}";
         assert_eq!(
            super::loader_version(manifest),
            Some("2026.11.23.2353-b51d77c")
         );
         assert_eq!(super::loader_version("{}"), None);
      }

      #[test]
      fn reads_listed_crcs() {
         const EXE: &str = "kittycord-phoenix-windows-x86_64.exe";
         const DLL: &str = "phoenix-windows-x86_64.dll";
         let manifest = "{\n  \"loader\": \"1\",\n  \"loader_crcs\": {\n    \
                         \"phoenix-windows-x86_64.dll\": 169525743\n  },\n  \
                         \"launcher_crcs\": {\n    \"sunbird-linux.sh\": 7,\n    \
                         \"kittycord-phoenix-windows-x86_64.exe\": 3735928559\n  },\n  \"plugins\": {}\n}";
         assert_eq!(super::listed_crc(manifest, EXE), Some(0xDEAD_BEEF));
         assert_eq!(super::listed_crc(manifest, DLL), Some(169_525_743));
         assert_eq!(super::listed_crc("{\"loader\": \"1\"}", DLL), None);
         assert_eq!(super::listed_crc("{\"kittycord-phoenix-windows-x86_64.exe\": \"x\"}", EXE), None);
      }

      #[test]
      fn describes_errors_for_people() {
         use misstep::ResultExt as _;

         fn download() -> misstep::Result<()> {
            Err(std::io::Error::other("HTTP 404")).context("fetching version.json")?;
            Ok(())
         }
         let err = download().context("Kittycord couldn't download its files.").unwrap_err();
         assert_eq!(
            super::describe(&err),
            "Kittycord couldn't download its files.\n\nDetails: fetching version.json: HTTP 404"
         );
         let bare: misstep::Report = std::io::Error::other("no context").into();
         assert_eq!(super::describe(&bare), "no context");
      }

      #[test]
      fn checks_a_downloaded_launcher() {
         // The standard CRC-32 check value.
         assert_eq!(crc32fast::hash(b"123456789"), 0xCBF4_3926);
         let exe = b"MZ\x90\0rest";
         let crc = crc32fast::hash(exe);
         assert!(super::is_launcher(exe, crc));
         assert!(!super::is_launcher(exe, crc ^ 1));
         assert!(!super::is_launcher(b"<html>", crc32fast::hash(b"<html>")));
      }

      #[test]
      fn replaces_a_file_through_old() {
         let dir = std::env::temp_dir().join(format!("sunbird-replace-{}", std::process::id()));
         let _ = std::fs::remove_dir_all(&dir);
         std::fs::create_dir_all(&dir).unwrap();
         let dest = dir.join("kittycord-phoenix.exe");
         let fresh = dir.join("kittycord-phoenix.exe.1.new");
         std::fs::write(&dest, "old").unwrap();
         std::fs::write(&fresh, "new").unwrap();
         super::replace(&dest, &fresh).unwrap();
         assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
         assert!(!fresh.exists() && !dir.join("kittycord-phoenix.exe.old").exists());
         // Without a fresh file it fails, and the current one goes back.
         assert!(super::replace(&dest, &fresh).is_err());
         assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
         std::fs::remove_dir_all(&dir).unwrap();
      }

      #[test]
      fn reads_auto_update_from_launcher_conf() {
         assert!(super::auto_update_in(""));
         assert!(super::auto_update_in("onboarded=true\nauto_update=true\n"));
         assert!(!super::auto_update_in(
            "onboarded=true\nauto_start=true\nauto_update=false\n"
         ));
         assert!(!super::auto_update_in("auto_update = false\r\n"));
      }

      #[test]
      fn reads_and_saves_the_channel() {
         use super::Channel;

         assert_eq!(Channel::from_conf(""), Channel::Stable);
         assert_eq!(
            Channel::from_conf("auto_update=true\r\nchannel = prerelease\r\n"),
            Channel::Prerelease
         );
         assert_eq!(Channel::from_conf("channel=nightly\n"), Channel::Stable);
         assert_eq!(
            super::with_channel("onboarded=true\nchannel=stable\n", Channel::Prerelease),
            "onboarded=true\nchannel=prerelease\n"
         );
         assert_eq!(Channel::Stable.base("https://a.test"), "https://a.test");
         assert_eq!(
            Channel::Prerelease.base("https://a.test"),
            "https://a.test/prerelease"
         );
         assert_eq!(
            Channel::of_version("2026.12.07.1200-abc1234-pre.3"),
            Channel::Prerelease
         );
         assert_eq!(
            Channel::of_version("2026.12.07.1200-abc1234"),
            Channel::Stable
         );
         let args = |list: &[&str]| {
            list
               .iter()
               .map(std::ffi::OsString::from)
               .collect::<Vec<_>>()
               .into_iter()
               .peekable()
         };
         let mut given = args(&["--channel", "prerelease", "--uninstall"]);
         assert_eq!(
            super::channel_arg(&mut given).unwrap(),
            Some(Channel::Prerelease)
         );
         assert_eq!(given.next().as_deref(), Some("--uninstall".as_ref()));
         assert_eq!(super::channel_arg(&mut args(&["--", "x"])).unwrap(), None);
         assert!(super::channel_arg(&mut args(&["--channel", "beta"])).is_err());
         assert!(super::channel_arg(&mut args(&["--channel"])).is_err());

         let mut given = args(&["--discord", "C:\\Canary", "--", "x"]);
         assert_eq!(
            super::discord_arg(&mut given).unwrap(),
            Some("C:\\Canary".into())
         );
         assert_eq!(given.next().as_deref(), Some("--".as_ref()));
         assert_eq!(super::discord_arg(&mut args(&["x.dll"])).unwrap(), None);
         assert!(super::discord_arg(&mut args(&["--discord"])).is_err());
         assert!(super::discord_arg(&mut args(&["--discord", ""])).is_err());
      }

      #[test]
      fn takes_a_wait_pid() {
         let args = |list: &[&str]| {
            list
               .iter()
               .map(std::ffi::OsString::from)
               .collect::<Vec<_>>()
               .into_iter()
               .peekable()
         };
         let mut given = args(&["--wait-pid", "4242", "--uninstall"]);
         assert_eq!(super::wait_pid(&mut given).unwrap(), Some(4242));
         assert_eq!(given.next().as_deref(), Some("--uninstall".as_ref()));
         assert_eq!(super::wait_pid(&mut args(&["--", "x"])).unwrap(), None);
         assert!(super::wait_pid(&mut args(&["--wait-pid", "nope"])).is_err());
         assert!(super::wait_pid(&mut args(&["--wait-pid"])).is_err());
      }

      #[test]
      fn waits_for_a_process_to_exit() {
         let started = std::time::Instant::now();
         super::wait_for_exit(u32::MAX, std::time::Duration::from_secs(15));
         assert!(started.elapsed() < std::time::Duration::from_secs(1));
         let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 2 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
         super::wait_for_exit(child.id(), std::time::Duration::from_secs(15));
         assert!(child.try_wait().unwrap().is_some());
      }

      #[test]
      fn allows_https_or_localhost_sites() {
         for ok in [
            "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta",
            "http://127.0.0.1:8765",
            "http://localhost",
            "http://localhost/x",
         ] {
            assert!(super::site_allowed(ok), "{ok}");
         }
         for bad in [
            "http://github.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "ftp://x",
         ] {
            assert!(!super::site_allowed(bad), "{bad}");
         }
      }
   }
}
