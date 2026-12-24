#[cfg(not(windows))]
fn main() {
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    #[cfg(target_os = "macos")]
    const PRELOAD: &str = "DYLD_INSERT_LIBRARIES";
    #[cfg(target_os = "macos")]
    const LIB: &str = "libkittycord.dylib";
    #[cfg(not(target_os = "macos"))]
    const PRELOAD: &str = "LD_PRELOAD";
    #[cfg(not(target_os = "macos"))]
    const LIB: &str = "libkittycord.so";

    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let brand = brand::Brand::from_args(&mut args).unwrap_or_else(|err| fail(err));
    let mut args = args.into_iter().map(PathBuf::from).peekable();
    let lib = library(
        args.next_if(|p| p.extension().is_some_and(|e| e == "so" || e == "dylib")),
        LIB,
    );

    #[cfg(target_os = "macos")]
    let target = args.next().unwrap_or_else(|| {
        let dev = PathBuf::from("/Applications/Discord Development.app");
        if dev.exists() {
            dev
        } else {
            PathBuf::from("/Applications/Discord Phoenix.app")
        }
    });
    #[cfg(not(target_os = "macos"))]
    let Some(target) = args.next() else {
        fail("usage: kittycord-inject [--name NAME] [--icon IMAGE] [LIBRARY] <discord-binary> [args...]");
    };
    if !target.exists() {
        fail(format_args!("Discord Phoenix not found at {}", target.display()));
    }

    // The shipped app uses the hardened runtime, which ignores DYLD_INSERT_LIBRARIES.
    #[cfg(target_os = "macos")]
    let target = if target.extension().is_some_and(|e| e == "app") {
        use std::os::unix::fs::MetadataExt;
        if target.join("Contents/Resources/kittycord-source").exists() {
            fail(format_args!(
                "{} is a Kittycord copy. Pass the original Discord Phoenix app",
                target.display()
            ));
        }
        let apps = std::env::var_os("HOME")
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
            .join("Applications");
        let copy = apps.join(
            brand
                .as_ref()
                .map_or("Kittycord Phoenix.app".into(), |brand| format!("{}.app", brand.name)),
        );
        let icns = brand.as_ref().map(|brand| brand.icns().unwrap_or_else(|err| fail(err)));
        let exe_rel = bundle::executable(&target).unwrap_or_else(|err| fail(err));
        let meta = match std::fs::metadata(target.join(&exe_rel)) {
            Ok(meta) => meta,
            Err(err) => fail(format_args!("{} is not Discord Phoenix: {err}", target.display())),
        };
        let mut stamp = format!(
            "{} {} {} {}",
            meta.size(),
            meta.mtime(),
            exe_rel.display(),
            lib.display()
        );
        if let Some(icns) = &icns {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut hash = DefaultHasher::new();
            icns.hash(&mut hash);
            stamp.push_str(&format!(" {} {:x}", copy.display(), hash.finish()));
        }
        let stamp_file = copy.join("Contents/Resources/kittycord-source");
        if brand.is_some() && copy.exists() && !stamp_file.exists() {
            fail(format_args!(
                "{} is another app. Use a different name or remove it",
                copy.display()
            ));
        }
        let adhoc = Command::new("/usr/bin/codesign")
            .arg("-dv")
            .arg(&copy)
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stderr).contains("Signature=adhoc"));
        if !adhoc || std::fs::read_to_string(&stamp_file).ok().as_deref() != Some(stamp.as_str()) {
            println!("kittycord-inject: copying {} to {}", target.display(), copy.display());
            for old in std::fs::read_dir(&apps).into_iter().flatten().flatten() {
                if old.path().join("Contents/Resources/kittycord-source").is_file() {
                    let _ = std::fs::remove_dir_all(old.path());
                }
            }
            let _ = std::fs::remove_dir_all(&copy);
            let _ = std::fs::create_dir_all(&apps);
            let mut plist = vec![
                ("LSEnvironment.DYLD_INSERT_LIBRARIES", lib.as_os_str()),
                ("LSEnvironment.DISCORD_DESKTOP_MALLOC_REEXEC", "1".as_ref()),
            ];
            if let Some(brand) = &brand {
                plist.extend([
                    ("CFBundleName", brand.name.as_ref().as_ref()),
                    ("CFBundleDisplayName", brand.name.as_ref().as_ref()),
                    ("CFBundleIconFile", "kittycord-branding".as_ref()),
                ]);
            }
            let ready = Command::new("/usr/bin/ditto")
                .arg(&target)
                .arg(&copy)
                .status()
                .is_ok_and(|s| s.success())
                && std::fs::write(&stamp_file, &stamp).is_ok()
                && icns.is_none_or(|icns| {
                    std::fs::write(copy.join("Contents/Resources/kittycord-branding.icns"), icns).is_ok()
                })
                && plist.iter().all(|(key, value)| {
                    Command::new("/usr/bin/plutil")
                        .arg("-replace")
                        .arg(key)
                        .arg("-string")
                        .arg(value)
                        .arg(copy.join("Contents/Info.plist"))
                        .status()
                        .is_ok_and(|s| s.success())
                })
                && (brand.is_none()
                    || Command::new("/usr/bin/plutil")
                        .args(["-remove", "CFBundleIconName"])
                        .arg(copy.join("Contents/Info.plist"))
                        .output()
                        .is_ok())
                && Command::new("/usr/bin/xattr")
                    .arg("-cr")
                    .arg(&copy)
                    .status()
                    .is_ok_and(|s| s.success())
                && Command::new("/usr/bin/codesign")
                    .args(["--force", "--deep", "--sign", "-"])
                    .arg(&copy)
                    .status()
                    .is_ok_and(|s| s.success());
            if !ready {
                let _ = std::fs::remove_dir_all(&copy);
                fail(format_args!("could not prepare {}", copy.display()));
            }
        }
        copy.join(exe_rel)
    } else {
        target
    };

    let mut cmd = Command::new(&target);
    // AppImages need FUSE; extract-and-run avoids it and keeps the preload valid.
    let appimage = target.extension().is_some_and(|e| e.eq_ignore_ascii_case("appimage"));
    #[cfg(target_os = "linux")]
    {
        let done = match (desktop::data_home(), &brand) {
            (Some(data), Some(brand)) => desktop::install(&data, brand, &lib, &target, appimage),
            (Some(data), None) => desktop::restore(&data),
            (None, Some(_)) => fail("HOME is not set"),
            (None, None) => Ok(()),
        };
        if let Err(err) = done {
            fail(format_args!("could not update the desktop entry: {err}"));
        }
    }
    if appimage {
        cmd.arg("--appimage-extract-and-run");
    }
    cmd.args(args);
    let preload = match std::env::var_os(PRELOAD) {
        Some(prev) if !prev.is_empty() => {
            let mut s = lib.clone().into_os_string();
            s.push(":");
            s.push(prev);
            s
        }
        _ => lib.clone().into_os_string(),
    };
    cmd.env(PRELOAD, preload);
    let err = cmd.exec();
    fail(format_args!("could not launch {}: {err}", target.display()));
}

fn library(given: Option<std::path::PathBuf>, beside_installer: &str) -> std::path::PathBuf {
    let lib = given.unwrap_or_else(|| {
        std::env::current_exe()
            .unwrap_or_else(|err| fail(format_args!("could not find the installer's own path: {err}")))
            .with_file_name(beside_installer)
    });
    let lib = std::fs::canonicalize(&lib).unwrap_or(lib);
    if !lib.exists() {
        fail(format_args!("library not found: {}", lib.display()));
    }
    lib
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("kittycord-inject: {message}");
    std::process::exit(1);
}

#[cfg(any(windows, target_os = "macos", test))]
#[path = "../../kittycord-loader/src/patches/repatch/packaging.rs"]
mod packaging;

#[cfg(any(target_os = "macos", test))]
mod bundle;

mod brand;

#[cfg(windows)]
mod branding;

#[cfg(target_os = "linux")]
mod desktop;

#[cfg(windows)]
fn main() {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let brand = brand::Brand::from_args(&mut args).unwrap_or_else(|err| fail(err));
    if let [install, extra, ..] = args.as_slice()
        && install == "--install"
    {
        fail(format_args!("unexpected argument {}", extra.display()));
    }
    match args.first().and_then(|arg| arg.to_str()) {
        Some("--install") => report(
            app_dir().and_then(|app| {
                let loader = std::env::current_exe().map_err(SetupError::NoInstallerPath)?;
                let ask = |question: &str| {
                    print!("kittycord-inject: {question} ");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                    let mut answer = String::new();
                    let _ = std::io::stdin().read_line(&mut answer);
                    answer.trim().to_owned()
                };
                let brand = if brand.is_some() {
                    brand
                } else if !matches!(
                    ask("apply Kittycord branding? [Y/n]").to_ascii_lowercase().as_str(),
                    "n" | "no"
                ) {
                    let name = ask("name [Kittycord]:");
                    let image = ask("image file [Kittycord icon]:");
                    Some(brand::Brand::new(&name, image.trim_matches('"').as_ref()).map_err(SetupError::Brand)?)
                } else {
                    None
                };
                install(&app, &loader.with_file_name("kittycord.dll"), brand.as_ref()).map(Some)
            }),
            "installed. Launch Kittycord normally.",
        ),
        _ if brand.is_some() => fail("--name, --icon and --image only work with --install"),
        Some("--uninstall") => report(app_dir().and_then(|app| uninstall(&app)), "uninstalled."),
        _ => launch_and_inject(),
    }
}

#[cfg(windows)]
#[path = "../../kittycord-loader/src/patches/repatch/load_config.rs"]
mod load_config;

#[cfg(windows)]
use load_config::{DependentFlags, FileOffset, SavedFlags};

#[cfg(windows)]
#[derive(Debug)]
enum SetupError {
    NoLocalAppData,
    NoInstallerPath(std::io::Error),
    NotInstalled(std::path::PathBuf),
    DiscordMissing(std::path::PathBuf),
    LoaderMissing(std::path::PathBuf),
    Packaging(packaging::PackagingError),
    LoadFlagsNotFound(std::path::PathBuf),
    ExeNotWritable(std::path::PathBuf, std::io::Error),
    ExeWrite(std::path::PathBuf, std::io::Error),
    Write(&'static str, std::io::Error),
    Brand(String),
}

#[cfg(windows)]
impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            SetupError::NoLocalAppData => write!(f, "LOCALAPPDATA is not set"),
            SetupError::NoInstallerPath(err) => write!(f, "could not find the installer's own path: {err}"),
            SetupError::DiscordMissing(path) => write!(f, "Discord Phoenix not found at {}", path.display()),
            SetupError::LoaderMissing(path) => write!(f, "{} not found next to the installer", path.display()),
            SetupError::NotInstalled(app) => write!(f, "Discord Phoenix is not installed at {}", app.display()),
            SetupError::Packaging(packaging::PackagingError::Missing(path)) => {
                write!(f, "{} is missing. Update or reinstall Discord Phoenix", path.display())
            }
            SetupError::Packaging(err) => write!(f, "{err}"),
            SetupError::LoadFlagsNotFound(exe) => {
                write!(f, "could not locate DependentLoadFlags in {}", exe.display())
            }
            SetupError::ExeNotWritable(exe, err) => write!(
                f,
                "could not open {} for writing ({err}). Close Discord Phoenix if it is running. Nothing was changed",
                exe.display()
            ),
            SetupError::ExeWrite(exe, err) => write!(f, "could not write {}: {err}", exe.display()),
            SetupError::Write(what, err) => write!(f, "could not write {what}: {err}"),
            SetupError::Brand(err) => write!(f, "{err}. Nothing was changed"),
        }
    }
}

#[cfg(windows)]
#[derive(Debug, PartialEq)]
enum Installed {
    Patched { from: DependentFlags, to: DependentFlags },
    AlreadyAllowsAppDir,
}

#[cfg(windows)]
impl std::fmt::Display for Installed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Installed::Patched { from, to } => write!(f, "DependentLoadFlags {:#06x} -> {:#06x}", from.0, to.0),
            Installed::AlreadyAllowsAppDir => write!(f, "DependentLoadFlags already allows the app dir"),
        }
    }
}

#[cfg(windows)]
#[derive(Debug, PartialEq)]
enum Uninstalled {
    Restored(DependentFlags),
    OtherFlags {
        exe: std::path::PathBuf,
        flags: DependentFlags,
    },
    OtherBuild {
        exe: std::path::PathBuf,
    },
    NoRecord,
}

#[cfg(windows)]
impl std::fmt::Display for Uninstalled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Uninstalled::Restored(flags) => write!(f, "restored DependentLoadFlags to {:#06x}", flags.0),
            Uninstalled::OtherFlags { exe, flags } => write!(
                f,
                "{} has other DependentLoadFlags ({:#06x}) than the install wrote, left its DependentLoadFlags alone",
                exe.display(),
                flags.0
            ),
            Uninstalled::OtherBuild { exe } => write!(
                f,
                "{} is not the build that was patched, left its DependentLoadFlags alone",
                exe.display()
            ),
            Uninstalled::NoRecord => write!(f, "no install record, left DependentLoadFlags as it is"),
        }
    }
}

#[cfg(windows)]
fn app_dir() -> Result<std::path::PathBuf, SetupError> {
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(SetupError::NoLocalAppData)?);
    let standalone = local.join("DiscordPhoenix").join("app");
    if standalone.is_dir() {
        return Ok(standalone);
    }
    let launcher = ["Discord", "DiscordPTB", "DiscordCanary", "DiscordDevelopment"]
        .iter()
        .find_map(|name| {
            std::fs::read_dir(local.join(name))
                .ok()?
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let version = name
                        .strip_prefix("phoenix-")?
                        .split('.')
                        .map(str::parse::<u32>)
                        .collect::<Result<Vec<_>, _>>()
                        .ok()?;
                    let dir = entry.path();
                    packaging::runtime_executable(&dir)
                        .is_ok_and(|exe| exe.is_file())
                        .then_some((version, dir))
                })
                .max_by(|a, b| a.0.cmp(&b.0))
                .map(|(_, dir)| dir)
        });
    Ok(launcher.unwrap_or(standalone))
}

#[cfg(windows)]
fn phoenix_exe(app: &std::path::Path) -> Result<std::path::PathBuf, SetupError> {
    if !app.is_dir() {
        return Err(SetupError::NotInstalled(app.to_owned()));
    }
    let exe = packaging::runtime_executable(app).map_err(SetupError::Packaging)?;
    if !exe.is_file() {
        return Err(SetupError::DiscordMissing(exe));
    }
    Ok(exe)
}

#[cfg(windows)]
impl SavedFlags {
    fn same_place(&self, now: &load_config::LoadFlags) -> bool {
        self.offset == now.offset && self.build.is_none_or(|build| build == now.build)
    }

    fn was_patched_into(&self, now: &load_config::LoadFlags) -> bool {
        self.same_place(now) && !self.value.allows_app_dir() && now.value == self.value.with_app_dir()
    }
}

#[cfg(windows)]
fn open_for_patching(exe: &std::path::Path) -> Result<std::fs::File, SetupError> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(exe)
        .map_err(|err| SetupError::ExeNotWritable(exe.to_owned(), err))
}

#[cfg(windows)]
fn write_flags(
    exe: &std::path::Path,
    file: &mut std::fs::File,
    offset: FileOffset,
    val: DependentFlags,
) -> Result<(), SetupError> {
    use std::io::{Seek, SeekFrom, Write};
    file.seek(SeekFrom::Start(offset.0))
        .and_then(|_| file.write_all(&val.0.to_le_bytes()))
        .and_then(|()| file.sync_all())
        .map_err(|err| SetupError::ExeWrite(exe.to_owned(), err))
}

#[cfg(windows)]
fn remove_if_present(path: &std::path::Path, what: &'static str) -> Result<(), SetupError> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(SetupError::Write(what, err)),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn install(
    app: &std::path::Path,
    loader: &std::path::Path,
    brand: Option<&brand::Brand>,
) -> Result<Installed, SetupError> {
    if !loader.is_file() {
        return Err(SetupError::LoaderMissing(loader.to_owned()));
    }
    let exe = phoenix_exe(app)?;
    let flags = load_config::load_flags(&exe).ok_or_else(|| SetupError::LoadFlagsNotFound(exe.clone()))?;
    let val = flags.value;
    let mut patching = open_for_patching(&exe)?;
    branding::uninstall(app, &mut patching).map_err(|err| SetupError::Write("Kittycord branding backup", err))?;
    let staged = app.join("version.dll.new");
    std::fs::copy(loader, &staged)
        .and_then(|_| std::fs::rename(&staged, app.join("version.dll")))
        .map_err(|err| {
            let _ = std::fs::remove_file(&staged);
            SetupError::Write("version.dll", err)
        })?;
    if val.allows_app_dir() {
        drop(patching);
        if let Some(brand) = brand {
            branding::install(app, &exe, brand).map_err(|err| SetupError::Write("Kittycord branding", err))?;
        }
        return Ok(Installed::AlreadyAllowsAppDir);
    }
    std::fs::write(app.join(load_config::RECORD), flags.record())
        .map_err(|err| SetupError::Write(load_config::RECORD, err))?;
    let patched = val.with_app_dir();
    write_flags(&exe, &mut patching, flags.offset, patched)?;
    drop(patching);
    if let Some(brand) = brand {
        branding::install(app, &exe, brand).map_err(|err| SetupError::Write("Kittycord branding", err))?;
    }
    Ok(Installed::Patched { from: val, to: patched })
}

#[cfg(windows)]
fn uninstall(app: &std::path::Path) -> Result<Option<Uninstalled>, SetupError> {
    let exe = phoenix_exe(app)?;
    let bak = app.join(load_config::RECORD);
    let saved = std::fs::read_to_string(&bak)
        .ok()
        .and_then(|text| SavedFlags::parse(&text));
    let mut patching = open_for_patching(&exe)?;
    branding::uninstall(app, &mut patching).map_err(|err| SetupError::Write("Kittycord branding backup", err))?;
    remove_if_present(&app.join("version.dll"), "version.dll")?;
    let outcome = if let Some(saved) = saved {
        match load_config::load_flags(&exe) {
            Some(now) if saved.was_patched_into(&now) => {
                write_flags(&exe, &mut patching, now.offset, saved.value)?;
                Some(Uninstalled::Restored(saved.value))
            }
            Some(now) if (now.offset, now.value) == (saved.offset, saved.value) => None,
            Some(now) if saved.same_place(&now) => Some(Uninstalled::OtherFlags { exe, flags: now.value }),
            Some(_) => Some(Uninstalled::OtherBuild { exe }),
            None => return Err(SetupError::LoadFlagsNotFound(exe)),
        }
    } else if load_config::load_flags(&exe).is_some_and(|now| now.value.allows_app_dir()) {
        Some(Uninstalled::NoRecord)
    } else {
        None
    };
    remove_if_present(&bak, load_config::RECORD)?;
    Ok(outcome)
}

#[cfg(windows)]
fn report(result: Result<Option<impl std::fmt::Display>, SetupError>, closing: &str) {
    match result {
        Ok(outcome) => {
            if let Some(line) = outcome {
                println!("kittycord-inject: {line}");
            }
            println!("kittycord-inject: {closing}");
        }
        Err(err) => fail(err),
    }
}

#[cfg(windows)]
fn launch_and_inject() {
    use std::env;
    use std::ffi::{OsStr, OsString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::ptr;

    type Handle = *mut c_void;

    #[repr(C)]
    struct ProcessInformation {
        process: Handle,
        thread: Handle,
        process_id: u32,
        thread_id: u32,
    }

    #[repr(C)]
    struct StartupInfo {
        cb: u32,
        strings: [*mut u16; 3],
        placement: [u32; 8],
        show_window: u16,
        reserved_size: u16,
        reserved: *mut u8,
        std_handles: [Handle; 3],
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(std::mem::size_of::<StartupInfo>() == 104);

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
            startup: *const StartupInfo,
            info: *mut ProcessInformation,
        ) -> i32;
        fn VirtualAllocEx(process: Handle, addr: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
        fn WriteProcessMemory(
            process: Handle,
            addr: *mut c_void,
            buffer: *const c_void,
            size: usize,
            written: *mut usize,
        ) -> i32;
        fn GetModuleHandleW(name: *const u16) -> Handle;
        fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
        fn QueueUserAPC(func: *const c_void, thread: Handle, data: usize) -> u32;
        fn ResumeThread(thread: Handle) -> u32;
        fn TerminateProcess(process: Handle, code: u32) -> i32;
        fn GetLastError() -> u32;
    }

    const CREATE_SUSPENDED: u32 = 0x4;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const PAGE_READWRITE: u32 = 0x4;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let dll = library(
        env::args_os()
            .nth(1)
            .map(PathBuf::from)
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"))),
        "kittycord.dll",
    );

    let app = app_dir().unwrap_or_else(|err| fail(err));
    let exe = phoenix_exe(&app).unwrap_or_else(|err| fail(err));
    if open_for_patching(&exe).is_ok()
        && let Err(err) = brand::Brand::new("", "".as_ref())
            .and_then(|brand| branding::install(&app, &exe, &brand).map_err(|err| err.to_string()))
    {
        eprintln!("kittycord-inject: could not apply Kittycord branding: {err}");
    }

    let exe_w = wide(exe.as_os_str());
    let mut cmd_w = wide(&OsString::from(format!("\"{}\"", exe.display())));
    let dir_w = wide(app.as_os_str());

    let startup = StartupInfo {
        cb: std::mem::size_of::<StartupInfo>() as u32,
        strings: [ptr::null_mut(); 3],
        placement: [0; 8],
        show_window: 0,
        reserved_size: 0,
        reserved: ptr::null_mut(),
        std_handles: [ptr::null_mut(); 3],
    };
    let mut info: ProcessInformation = unsafe { std::mem::zeroed() };

    // SAFETY: standard CreateProcessW with a null-terminated path and command.
    let started = unsafe {
        CreateProcessW(
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_SUSPENDED,
            ptr::null(),
            dir_w.as_ptr(),
            &startup,
            &mut info,
        )
    };
    if started == 0 {
        fail(format_args!("could not launch Discord: error {}", unsafe {
            GetLastError()
        }));
    }
    // SAFETY: CreateProcessW succeeded, so both handles are open and owned by nothing else.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(info.process),
            OwnedHandle::from_raw_handle(info.thread),
        )
    };

    let dll_w = wide(dll.as_os_str());
    let bytes = dll_w.len() * 2;
    // SAFETY: the process was just created suspended; the handle is valid.
    let remote = unsafe {
        VirtualAllocEx(
            process.as_raw_handle(),
            ptr::null(),
            bytes,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        )
    };
    let kernel32 = unsafe { GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr()) };
    let load_library = unsafe { GetProcAddress(kernel32, c"LoadLibraryW".as_ptr().cast()) };

    let queued = !remote.is_null()
        && !load_library.is_null()
        && unsafe {
            WriteProcessMemory(
                process.as_raw_handle(),
                remote,
                dll_w.as_ptr().cast(),
                bytes,
                ptr::null_mut(),
            )
        } != 0
        && unsafe { QueueUserAPC(load_library, thread.as_raw_handle(), remote as usize) } != 0;

    if !queued {
        let error = unsafe { GetLastError() };
        // SAFETY: the suspended process we created, torn down since injection failed.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        drop(thread);
        drop(process);
        fail(format_args!("injection failed: error {error}"));
    }

    // SAFETY: resuming the thread runs the queued LoadLibraryW during init.
    unsafe { ResumeThread(thread.as_raw_handle()) };
    drop(thread);
    drop(process);
    println!(
        "kittycord-inject: loaded into Discord Phoenix (pid {})",
        info.process_id
    );
    if app.join("version.dll").is_file() {
        println!(
            "kittycord-inject: version.dll is installed there, so that copy attached first and this one stays idle"
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};

    use load_config::tests::{BUILD, SHIPPED_FLAGS, discord_exe};

    const RECORD: &str = "8286 2048 1610612737";
    const FILE_SHARE_READ: u32 = 1;
    const KITTYCORD: brand::Brand = brand::Brand {
        name: std::borrow::Cow::Borrowed("Kittycord"),
        image: None,
    };

    fn shipped() -> Vec<u8> {
        discord_exe(BUILD, 0x3010, SHIPPED_FLAGS)
    }

    fn app_with(name: &str, exe: &[u8]) -> (PathBuf, PathBuf) {
        let app = std::env::temp_dir().join(format!("kittycord-inject-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&app);
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Discord.exe"), exe).unwrap();
        std::fs::write(
            app.join(packaging::PACKAGING),
            r#"{"runtime_executable": "Discord.exe"}"#,
        )
        .unwrap();
        let loader = app.join("kittycord.dll");
        std::fs::write(&loader, b"loader bytes").unwrap();
        (app, loader)
    }

    fn hold_like_a_running_image(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    #[test]
    fn install_patches_the_flags_and_uninstall_puts_every_byte_back() {
        let shipped = shipped();
        let (app, loader) = app_with("roundtrip", &shipped);

        assert_eq!(
            install(&app, &loader, Some(&KITTYCORD)).unwrap(),
            Installed::Patched {
                from: DependentFlags(SHIPPED_FLAGS),
                to: DependentFlags(0x0A00)
            }
        );
        let mut patched = shipped.clone();
        patched[0x205E..0x2060].copy_from_slice(&0x0A00u16.to_le_bytes());
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), patched);
        assert_eq!(std::fs::read(app.join("version.dll")).unwrap(), b"loader bytes");
        assert_eq!(std::fs::read_to_string(app.join(load_config::RECORD)).unwrap(), RECORD);

        assert_eq!(
            install(&app, &loader, Some(&KITTYCORD)).unwrap(),
            Installed::AlreadyAllowsAppDir
        );
        assert_eq!(std::fs::read_to_string(app.join(load_config::RECORD)).unwrap(), RECORD);

        assert_eq!(
            uninstall(&app).unwrap(),
            Some(Uninstalled::Restored(DependentFlags(SHIPPED_FLAGS)))
        );
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped);
        assert!(!app.join("version.dll").exists());
        assert!(!app.join(load_config::RECORD).exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn install_without_branding_drops_the_branding_record() {
        let (app, loader) = app_with("no-branding", &shipped());
        let record = app.join(load_config::BRANDING_RECORD);
        let mut bytes = b"EQB1".to_vec();
        bytes.extend([0; 12]);
        bytes.extend(1u32.to_le_bytes());
        bytes.extend([0, 1]);
        std::fs::write(&record, bytes).unwrap();

        install(&app, &loader, None).unwrap();
        assert!(!record.exists());
        assert!(app.join("version.dll").exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn install_changes_nothing_while_discord_holds_its_exe() {
        let shipped = shipped();
        let (app, loader) = app_with("install-locked", &shipped);
        let running = hold_like_a_running_image(&app.join("Discord.exe"));

        assert!(matches!(
            install(&app, &loader, Some(&KITTYCORD)),
            Err(SetupError::ExeNotWritable(..))
        ));
        drop(running);
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped);
        assert!(!app.join("version.dll").exists());
        assert!(!app.join(load_config::RECORD).exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn install_without_the_loader_leaves_discord_alone() {
        let shipped = shipped();
        let (app, loader) = app_with("no-loader", &shipped);
        std::fs::remove_file(&loader).unwrap();

        assert!(matches!(
            install(&app, &loader, Some(&KITTYCORD)),
            Err(SetupError::LoaderMissing(_))
        ));
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped);
        assert!(!app.join(load_config::RECORD).exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn uninstall_keeps_its_record_while_discord_holds_its_exe() {
        let (app, loader) = app_with("uninstall-locked", &shipped());
        install(&app, &loader, Some(&KITTYCORD)).unwrap();
        let installed = std::fs::read(app.join("Discord.exe")).unwrap();
        let running = hold_like_a_running_image(&app.join("Discord.exe"));

        assert!(matches!(uninstall(&app), Err(SetupError::ExeNotWritable(..))));
        drop(running);
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), installed);
        assert!(app.join("version.dll").exists());
        assert_eq!(std::fs::read_to_string(app.join(load_config::RECORD)).unwrap(), RECORD);

        uninstall(&app).unwrap();
        assert!(!app.join(load_config::RECORD).exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn uninstall_does_not_write_into_another_build() {
        let later_builds = [
            (discord_exe(BUILD + 1, 0x3400, SHIPPED_FLAGS), None),
            (discord_exe(BUILD + 1, 0x3400, 0x0A00), None),
            (discord_exe(BUILD + 1, 0x3010, 0x0A00), None),
            (discord_exe(BUILD, 0x3010, 0x0100), Some(DependentFlags(0x0100))),
        ];
        for (case, (updated, other_flags)) in later_builds.into_iter().enumerate() {
            let (app, loader) = app_with(&format!("updated-{case}"), &shipped());
            install(&app, &loader, Some(&KITTYCORD)).unwrap();
            std::fs::write(app.join("Discord.exe"), &updated).unwrap();
            let exe = app.join("Discord.exe");
            let left_alone = match other_flags {
                Some(flags) => Uninstalled::OtherFlags { exe, flags },
                None => Uninstalled::OtherBuild { exe },
            };

            assert_eq!(uninstall(&app).unwrap(), Some(left_alone), "case {case}");
            assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), updated, "case {case}");
            assert!(!app.join("version.dll").exists());
            assert!(!app.join(load_config::RECORD).exists());
            std::fs::remove_dir_all(&app).unwrap();
        }
    }

    #[test]
    fn every_outcome_reads_as_the_injector_prints_it() {
        let installed: Vec<String> = [
            Installed::Patched {
                from: DependentFlags(0x0800),
                to: DependentFlags(0x0A00),
            },
            Installed::AlreadyAllowsAppDir,
        ]
        .iter()
        .map(Installed::to_string)
        .collect();
        assert_eq!(
            installed,
            [
                "DependentLoadFlags 0x0800 -> 0x0a00",
                "DependentLoadFlags already allows the app dir",
            ]
        );
        let uninstalled: Vec<String> = [
            Uninstalled::Restored(DependentFlags(0x0800)),
            Uninstalled::OtherFlags {
                exe: PathBuf::from("Discord.exe"),
                flags: DependentFlags(0x0100),
            },
            Uninstalled::OtherBuild {
                exe: PathBuf::from("Discord.exe"),
            },
            Uninstalled::NoRecord,
        ]
        .iter()
        .map(Uninstalled::to_string)
        .collect();
        assert_eq!(
            uninstalled,
            [
                "restored DependentLoadFlags to 0x0800",
                "Discord.exe has other DependentLoadFlags (0x0100) than the install wrote, left its DependentLoadFlags alone",
                "Discord.exe is not the build that was patched, left its DependentLoadFlags alone",
                "no install record, left DependentLoadFlags as it is",
            ]
        );
    }

    #[test]
    fn uninstall_keeps_its_record_when_discord_cannot_be_read() {
        let (app, loader) = app_with("unreadable", &shipped());
        install(&app, &loader, Some(&KITTYCORD)).unwrap();
        std::fs::write(app.join("Discord.exe"), b"MZ, cut short by an update").unwrap();

        assert!(matches!(uninstall(&app), Err(SetupError::LoadFlagsNotFound(exe)) if exe == app.join("Discord.exe")));
        assert_eq!(std::fs::read_to_string(app.join(load_config::RECORD)).unwrap(), RECORD);
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn uninstall_restores_from_a_record_without_a_build() {
        let (app, loader) = app_with("old-record", &shipped());
        install(&app, &loader, Some(&KITTYCORD)).unwrap();
        std::fs::write(app.join(load_config::RECORD), "8286 2048").unwrap();

        uninstall(&app).unwrap();
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn setup_without_discord_says_where_it_looked() {
        let (app, loader) = app_with("no-discord", &shipped());
        std::fs::remove_file(app.join("Discord.exe")).unwrap();

        assert!(
            matches!(install(&app, &loader, Some(&KITTYCORD)), Err(SetupError::DiscordMissing(path)) if path == app.join("Discord.exe"))
        );
        assert!(matches!(uninstall(&app), Err(SetupError::DiscordMissing(_))));
        assert!(!app.join("version.dll").exists());
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn install_patches_the_executable_the_packaging_names() {
        let shipped = shipped();
        let (app, loader) = app_with("canary", &shipped);
        std::fs::write(app.join("DiscordCanary.exe"), &shipped).unwrap();
        std::fs::write(
            app.join(packaging::PACKAGING),
            r#"{"channel": "canary", "runtime_executable": "DiscordCanary.exe"}"#,
        )
        .unwrap();

        install(&app, &loader, Some(&KITTYCORD)).unwrap();
        assert_ne!(std::fs::read(app.join("DiscordCanary.exe")).unwrap(), shipped);
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped);
        uninstall(&app).unwrap();
        assert_eq!(std::fs::read(app.join("DiscordCanary.exe")).unwrap(), shipped);
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn errors_name_the_executable_the_packaging_names() {
        let (app, loader) = app_with("named", &shipped());
        std::fs::rename(app.join("Discord.exe"), app.join("DiscordCanary.exe")).unwrap();
        std::fs::write(
            app.join(packaging::PACKAGING),
            r#"{"runtime_executable": "DiscordCanary.exe"}"#,
        )
        .unwrap();
        install(&app, &loader, Some(&KITTYCORD)).unwrap();
        std::fs::write(app.join("DiscordCanary.exe"), b"MZ, cut short by an update").unwrap();

        let err = uninstall(&app).unwrap_err().to_string();
        assert!(err.contains("DiscordCanary.exe"), "{err}");
        assert!(!err.contains("Discord.exe"), "{err}");
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn setup_without_an_app_folder_says_phoenix_is_not_installed() {
        let (app, _) = app_with("not-installed", &shipped());
        std::fs::remove_dir_all(&app).unwrap();
        let loader_dir = app.with_file_name(format!("kittycord-inject-loader-{}", std::process::id()));
        std::fs::create_dir_all(&loader_dir).unwrap();
        let loader_copy = loader_dir.join("kittycord.dll");
        std::fs::write(&loader_copy, b"loader bytes").unwrap();

        for err in [
            install(&app, &loader_copy, Some(&KITTYCORD)).unwrap_err(),
            uninstall(&app).unwrap_err(),
        ] {
            assert!(matches!(&err, SetupError::NotInstalled(path) if *path == app));
            assert_eq!(
                err.to_string(),
                format!("Discord Phoenix is not installed at {}", app.display())
            );
        }
        assert!(!app.exists());
        std::fs::remove_dir_all(&loader_dir).unwrap();
    }

    #[test]
    fn setup_without_packaging_names_the_file_and_changes_nothing() {
        let shipped = shipped();
        let (app, loader) = app_with("no-packaging", &shipped);
        let packaging = app.join(packaging::PACKAGING);
        std::fs::remove_file(&packaging).unwrap();

        let missing = |result: Result<(), SetupError>| {
            let text = result.as_ref().map_err(ToString::to_string).err();
            matches!(result, Err(SetupError::Packaging(packaging::PackagingError::Missing(path))) if path == packaging)
                && text
                    == Some(format!(
                        "{} is missing. Update or reinstall Discord Phoenix",
                        packaging.display()
                    ))
        };
        assert!(missing(install(&app, &loader, Some(&KITTYCORD)).map(|_| ())));
        assert!(missing(uninstall(&app).map(|_| ())));
        assert_eq!(std::fs::read(app.join("Discord.exe")).unwrap(), shipped);
        assert!(!app.join("version.dll").exists());
        std::fs::remove_dir_all(&app).unwrap();
    }
}
