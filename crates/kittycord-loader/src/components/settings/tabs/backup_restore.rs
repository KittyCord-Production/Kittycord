use std::ffi::OsString;
#[cfg(windows)]
use std::ffi::c_void;
use std::io::Read;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::unix::ffi::OsStringExt;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::api::settings_model::{self, CLOUD_KEYS, CORE_KEYS, Literal, TOGGLES};
use crate::api::{datastore, styles};
use crate::components::gpui::{Div, Gpui, SharedString};
use crate::log;
use crate::patches::relaunch;
use crate::plugin_api::{notifications, settings};
use crate::plugins;

#[cfg(windows)]
#[repr(C)]
struct OpenFileName {
    size: u32,
    owner: *mut c_void,
    instance: *mut c_void,
    filter: *const u16,
    custom_filter: *mut u16,
    max_custom_filter: u32,
    filter_index: u32,
    file: *mut u16,
    max_file: u32,
    file_title: *mut u16,
    max_file_title: u32,
    initial_dir: *const u16,
    title: *const u16,
    flags: u32,
    file_offset: u16,
    file_extension: u16,
    default_ext: *const u16,
    custom_data: isize,
    hook: *const c_void,
    template_name: *const u16,
    reserved: *mut c_void,
    reserved_flags: u32,
    flags_ex: u32,
}

#[cfg(windows)]
#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(dialog: *mut OpenFileName) -> i32;
    fn GetSaveFileNameW(dialog: *mut OpenFileName) -> i32;
}

#[cfg(windows)]
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocalTime(time: *mut [u16; 8]);
}

#[cfg(windows)]
const OFN_OVERWRITEPROMPT: u32 = 0x2;
#[cfg(windows)]
const OFN_NOCHANGEDIR: u32 = 0x8;
#[cfg(windows)]
const OFN_ALLOWMULTISELECT: u32 = 0x200;
#[cfg(windows)]
const OFN_PATHMUSTEXIST: u32 = 0x800;
#[cfg(windows)]
const OFN_FILEMUSTEXIST: u32 = 0x1000;
#[cfg(windows)]
const OFN_EXPLORER: u32 = 0x80000;

const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const YELLOW: [f32; 4] = [0.11, 0.9, 0.55, 1.0];

// Mana button variants.
const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;

static STATUS: Mutex<Option<String>> = Mutex::new(None);
static RESTART: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
pub(crate) fn pick_json_path(default_name: Option<&str>) -> Option<PathBuf> {
    let filter: Vec<u16> = "JSON\0*.json\0\0".encode_utf16().collect();
    let extension: Vec<u16> = "json\0".encode_utf16().collect();
    let mut file = [0u16; 1024];
    if let Some(name) = default_name {
        for (slot, unit) in file.iter_mut().zip(name.encode_utf16()) {
            *slot = unit;
        }
    }
    let initial: Option<Vec<u16>> = std::env::var_os("APPDATA")
        .map(|dir| PathBuf::from(dir).join("Kittycord").join("settings"))
        .filter(|dir| default_name.is_none() && dir.is_dir())
        .map(|dir| dir.as_os_str().encode_wide().chain([0]).collect());
    // SAFETY: all-zero is a valid OPENFILENAMEW (null pointers, no flags).
    let mut dialog: OpenFileName = unsafe { std::mem::zeroed() };
    dialog.size = size_of::<OpenFileName>() as u32;
    dialog.filter = filter.as_ptr();
    dialog.file = file.as_mut_ptr();
    dialog.max_file = file.len() as u32;
    dialog.initial_dir = initial.as_ref().map_or(std::ptr::null(), |dir| dir.as_ptr());
    dialog.default_ext = extension.as_ptr();
    dialog.flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | if default_name.is_some() {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };
    // SAFETY: every buffer the dialog points at outlives the modal call.
    let picked = unsafe {
        CoInitializeEx(std::ptr::null_mut(), 0x2);
        if default_name.is_some() {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        }
    };
    let len = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
    (picked != 0).then(|| PathBuf::from(OsString::from_wide(&file[..len])))
}

#[cfg(target_os = "linux")]
pub(crate) fn pick_json_path(default_name: Option<&str>) -> Option<PathBuf> {
    let mut dialog = std::process::Command::new("zenity");
    dialog
        .env_remove("LD_PRELOAD")
        .args(["--file-selection", "--file-filter=JSON | *.json"]);
    if let Some(name) = default_name {
        dialog
            .args(["--save", "--confirm-overwrite"])
            .arg(format!("--filename={name}"));
    }
    let output = dialog.output().ok()?;
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

#[cfg(target_os = "macos")]
pub(crate) fn pick_json_path(default_name: Option<&str>) -> Option<PathBuf> {
    let script = if let Some(name) = default_name {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("POSIX path of (choose file name with prompt \"Save JSON File\" default name \"{escaped}\")")
    } else {
        "POSIX path of (choose file of type {\"public.json\"})".to_owned()
    };
    let output = std::process::Command::new("/usr/bin/osascript")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .args(["-e", &script])
        .output()
        .ok()?;
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

#[cfg(windows)]
pub(crate) fn pick_paths(extensions: &[String], multiple: bool) -> Vec<PathBuf> {
    let patterns = if extensions.is_empty() {
        "*.*".to_owned()
    } else {
        extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";")
    };
    let filter: Vec<u16> = format!("Files\0{patterns}\0\0").encode_utf16().collect();
    let mut file = vec![0u16; 1 << 16];
    // SAFETY: all-zero is a valid OPENFILENAMEW (null pointers, no flags).
    let mut dialog: OpenFileName = unsafe { std::mem::zeroed() };
    dialog.size = size_of::<OpenFileName>() as u32;
    dialog.filter = filter.as_ptr();
    dialog.file = file.as_mut_ptr();
    dialog.max_file = file.len() as u32;
    dialog.flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | OFN_FILEMUSTEXIST
        | if multiple { OFN_ALLOWMULTISELECT } else { 0 };
    // SAFETY: every buffer the dialog points at outlives the modal call.
    let picked = unsafe {
        CoInitializeEx(std::ptr::null_mut(), 0x2);
        GetOpenFileNameW(&mut dialog)
    };
    if picked == 0 {
        return Vec::new();
    }
    let end = file.windows(2).position(|pair| pair == [0, 0]).unwrap_or(file.len());
    let mut parts = file[..end]
        .split(|&unit| unit == 0)
        .map(|part| PathBuf::from(OsString::from_wide(part)));
    let Some(first) = parts.next() else { return Vec::new() };
    let rest: Vec<PathBuf> = parts.map(|name| first.join(name)).collect();
    if rest.is_empty() { vec![first] } else { rest }
}

#[cfg(target_os = "linux")]
pub(crate) fn pick_paths(extensions: &[String], multiple: bool) -> Vec<PathBuf> {
    let mut dialog = std::process::Command::new("zenity");
    dialog
        .env_remove("LD_PRELOAD")
        .args(["--file-selection", "--separator=\n"]);
    if !extensions.is_empty() {
        let patterns = extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(" ");
        dialog.arg(format!("--file-filter=Files | {patterns}"));
    }
    if multiple {
        dialog.arg("--multiple");
    }
    let Ok(output) = dialog.output() else { return Vec::new() };
    if !output.status.success() {
        return Vec::new();
    }
    output
        .stdout
        .split(|&byte| byte == b'\n')
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsString::from_vec(path.to_vec())))
        .collect()
}

#[cfg(target_os = "macos")]
pub(crate) fn pick_paths(extensions: &[String], multiple: bool) -> Vec<PathBuf> {
    let types = if extensions.is_empty() {
        String::new()
    } else {
        let quoted: Vec<String> = extensions.iter().map(|ext| format!("\"{ext}\"")).collect();
        format!(" of type {{{}}}", quoted.join(", "))
    };
    let script = format!(
        "set picked to (choose file{types}{}) as list\nset out to \"\"\nrepeat with f in picked\nset out to out & POSIX path of f & linefeed\nend repeat\nreturn out",
        if multiple {
            " with multiple selections allowed"
        } else {
            ""
        }
    );
    let Ok(output) = std::process::Command::new("/usr/bin/osascript")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .args(["-e", &script])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    output
        .stdout
        .split(|&byte| byte == b'\n')
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsString::from_vec(path.to_vec())))
        .collect()
}

#[cfg(windows)]
pub(crate) fn save_path(default_name: &str) -> Option<PathBuf> {
    let extension = std::path::Path::new(default_name)
        .extension()
        .map_or_else(String::new, |ext| ext.to_string_lossy().into_owned());
    let filter: Vec<u16> = if extension.is_empty() {
        "Files\0*.*\0\0".to_owned()
    } else {
        format!("Files\0*.{extension}\0\0")
    }
    .encode_utf16()
    .collect();
    let default_ext: Vec<u16> = extension.encode_utf16().chain([0]).collect();
    let mut file = [0u16; 1024];
    for (slot, unit) in file[..1023].iter_mut().zip(default_name.encode_utf16()) {
        *slot = unit;
    }
    // SAFETY: all-zero is a valid OPENFILENAMEW (null pointers, no flags).
    let mut dialog: OpenFileName = unsafe { std::mem::zeroed() };
    dialog.size = size_of::<OpenFileName>() as u32;
    dialog.filter = filter.as_ptr();
    dialog.file = file.as_mut_ptr();
    dialog.max_file = file.len() as u32;
    dialog.default_ext = if extension.is_empty() {
        std::ptr::null()
    } else {
        default_ext.as_ptr()
    };
    dialog.flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT;
    // SAFETY: every buffer the dialog points at outlives the modal call.
    let picked = unsafe {
        CoInitializeEx(std::ptr::null_mut(), 0x2);
        GetSaveFileNameW(&mut dialog)
    };
    let len = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
    (picked != 0).then(|| PathBuf::from(OsString::from_wide(&file[..len])))
}

#[cfg(target_os = "linux")]
pub(crate) fn save_path(default_name: &str) -> Option<PathBuf> {
    let output = std::process::Command::new("zenity")
        .env_remove("LD_PRELOAD")
        .args(["--file-selection", "--save", "--confirm-overwrite"])
        .arg(format!("--filename={default_name}"))
        .output()
        .ok()?;
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

#[cfg(target_os = "macos")]
pub(crate) fn save_path(default_name: &str) -> Option<PathBuf> {
    let escaped = default_name.replace('\\', "\\\\").replace('"', "\\\"");
    let output = std::process::Command::new("/usr/bin/osascript")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .args([
            "-e",
            &format!("POSIX path of (choose file name default name \"{escaped}\")"),
        ])
        .output()
        .ok()?;
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

#[cfg(windows)]
fn pick(save: Option<&str>) -> Option<PathBuf> {
    let filter: Vec<u16> = "JSON\0*.json\0\0".encode_utf16().collect();
    let extension: Vec<u16> = "json\0".encode_utf16().collect();
    let mut file = [0u16; 1024];
    if let Some(kind) = save {
        let mut time = [0u16; 8];
        // SAFETY: SYSTEMTIME is eight u16 fields.
        unsafe { GetLocalTime(&mut time) };
        let name = format!(
            "kittycord-{kind}-backup-{:04}-{:02}-{:02}.json",
            time[0], time[1], time[3]
        );
        for (slot, unit) in file.iter_mut().zip(name.encode_utf16()) {
            *slot = unit;
        }
    }
    // Desktop Equicord keeps its settings.json here.
    let initial: Option<Vec<u16>> = std::env::var_os("APPDATA")
        .map(|dir| PathBuf::from(dir).join("Kittycord").join("settings"))
        .filter(|dir| save.is_none() && dir.is_dir())
        .map(|dir| dir.as_os_str().encode_wide().chain([0]).collect());
    // SAFETY: all-zero is a valid OPENFILENAMEW (null pointers, no flags).
    let mut dialog: OpenFileName = unsafe { std::mem::zeroed() };
    dialog.size = size_of::<OpenFileName>() as u32;
    dialog.filter = filter.as_ptr();
    dialog.file = file.as_mut_ptr();
    dialog.max_file = file.len() as u32;
    dialog.initial_dir = initial.as_ref().map_or(std::ptr::null(), |dir| dir.as_ptr());
    dialog.default_ext = extension.as_ptr();
    dialog.flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | if save.is_some() {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };
    // SAFETY: every buffer the dialog points at outlives the modal call.
    let picked = unsafe {
        CoInitializeEx(std::ptr::null_mut(), 0x2);
        if save.is_some() {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        }
    };
    let len = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
    (picked != 0).then(|| PathBuf::from(OsString::from_wide(&file[..len])))
}

#[cfg(target_os = "linux")]
fn pick(save: Option<&str>) -> Option<PathBuf> {
    let mut dialog = std::process::Command::new("zenity");
    dialog
        .env_remove("LD_PRELOAD")
        .args(["--file-selection", "--file-filter=JSON | *.json"]);
    if let Some(kind) = save {
        let date = std::process::Command::new("date")
            .env_remove("LD_PRELOAD")
            .arg("+%F")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default();
        dialog
            .args(["--save", "--confirm-overwrite"])
            .arg(format!("--filename=kittycord-{kind}-backup-{date}.json"));
    } else if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("Kittycord").join("settings"))
        .filter(|dir| dir.is_dir())
    {
        dialog.arg(format!("--filename={}/", dir.display()));
    }
    let output = match dialog.output() {
        Ok(output) => output,
        Err(err) => {
            report(format!("Could not open the file picker (zenity): {err}"));
            return None;
        }
    };
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

#[cfg(target_os = "macos")]
fn pick(save: Option<&str>) -> Option<PathBuf> {
    let script = if let Some(kind) = save {
        let date = std::process::Command::new("/bin/date")
            .env_remove("DYLD_INSERT_LIBRARIES")
            .arg("+%F")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default();
        format!(
            "POSIX path of (choose file name with prompt \"Export Kittycord Backup\" default name \"kittycord-{kind}-backup-{date}.json\")"
        )
    } else if let Some(dir) = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/Kittycord/settings"))
        .filter(|dir| dir.is_dir())
    {
        format!(
            "POSIX path of (choose file of type {{\"public.json\"}} default location POSIX file \"{}\")",
            dir.display().to_string().replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        "POSIX path of (choose file of type {\"public.json\"})".to_owned()
    };
    let output = match std::process::Command::new("/usr/bin/osascript")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .args(["-e", &script])
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            report(format!("Could not open the file picker: {err}"));
            return None;
        }
    };
    let path = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

fn report(status: String) -> String {
    log(&format!("settings: {status}"));
    if let Ok(mut slot) = STATUS.lock() {
        *slot = Some(status.clone());
    }
    status
}

fn finish_import(imported: Result<(usize, usize), String>, notify: bool) {
    let toast = match imported {
        Ok((0, 0)) => report("Failed to import settings: That backup has no Kittycord settings.".to_owned()),
        Ok((count, extra)) => {
            RESTART.store(true, Ordering::Relaxed);
            let msg = match (count, extra) {
                (c, 0) => format!("Imported {c} settings."),
                (0, e) => format!("Imported {e} backup items."),
                (c, e) => format!("Imported {c} settings and {e} backup items."),
            };
            report(msg);
            "Settings successfully imported. Restart to apply changes!".to_owned()
        }
        Err(err) => report(format!("Failed to import settings: {err}")),
    };
    if notify {
        notifications::show(toast);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Scope {
    All,
    Plugins,
    Css,
    DataStore,
}

fn keys(scope: Scope, import: Option<&serde_json::Value>) -> Vec<(String, Literal)> {
    let mut keys = Vec::new();
    if matches!(scope, Scope::All | Scope::Plugins) {
        keys.extend(TOGGLES.iter().map(|t| (t.key.to_owned(), Literal::Bool(t.default))));
        keys.extend(CORE_KEYS.map(|(key, default)| (key.to_owned(), default)));
        keys.extend(CLOUD_KEYS.map(|(key, default)| (key.to_owned(), default)));
        keys.extend(settings::plugin_keys(import));
    }
    keys
}

pub(crate) fn import_json(json: serde_json::Value, scope: Scope) -> Result<(usize, usize), String> {
    if matches!(scope, Scope::All | Scope::DataStore)
        && let Some(ds) = json.get("dataStore")
        && !ds.is_array()
    {
        return Err("dataStore backup must be an array of [key, value] pairs".to_owned());
    }
    match scope {
        Scope::Css if json["quickCss"].as_str().is_none_or(str::is_empty) => return Err("CSS missing".to_owned()),
        Scope::DataStore if json.get("dataStore").is_none() => return Err("DataStore data missing".to_owned()),
        _ => {}
    }
    let count = settings_model::import(&json, keys(scope, Some(&json))).map_err(|err| err.to_string())?;
    let mut extra = 0usize;
    if matches!(scope, Scope::All | Scope::DataStore)
        && let Some(ds) = json.get("dataStore")
    {
        extra += datastore::import_entries(ds)?;
    }
    if matches!(scope, Scope::All | Scope::Css)
        && let Some(css) = json.get("quickCss").and_then(|v| v.as_str())
        && !css.is_empty()
    {
        styles::set_quick_css(css)?;
        extra += 1;
    }
    Ok((count, extra))
}

pub(crate) fn build_export(scope: Scope, minify: bool) -> String {
    let mut exported = match scope {
        Scope::All | Scope::Plugins => settings_model::export(keys(scope, None)),
        Scope::Css | Scope::DataStore => serde_json::json!({}),
    };
    if matches!(scope, Scope::All | Scope::DataStore) {
        exported["dataStore"] = datastore::export_entries();
    }
    if matches!(scope, Scope::All | Scope::Css) {
        exported["quickCss"] = serde_json::Value::from(styles::get_quick_css());
    }
    match minify {
        true => serde_json::to_string(&exported),
        false => serde_json::to_string_pretty(&exported),
    }
    .unwrap_or_default()
}

fn import_clipboard(_: &'static str) {
    let gpui_text = Gpui.clipboard_text().filter(|s| !s.trim().is_empty());
    std::thread::spawn(move || {
        let text = gpui_text.or_else(|| {
            plugins::natives::call("readClipboard", &serde_json::json!([]))
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .filter(|s| !s.trim().is_empty())
        });
        let Some(text) = text else {
            notifications::show(report("Clipboard does not contain text.".to_owned()));
            return;
        };
        if text.len() as u64 > IMPORT_LIMIT {
            finish_import(
                Err("clipboard content is too large to be a settings backup".to_owned()),
                true,
            );
            return;
        }
        let imported = serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|err| err.to_string())
            .and_then(|json| import_json(json, Scope::All));
        finish_import(imported, true);
    });
}

fn copy_backup_clipboard(_: &'static str) {
    std::thread::spawn(|| {
        if let Err(unknown) = settings_model::known() {
            notifications::show_with_kind(report(unknown.to_owned()), 3);
            return;
        }
        let text = build_export(Scope::All, false);
        let ok = plugins::natives::call("copyToClipboard", &serde_json::json!([text]))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if ok {
            notifications::show(report("Copied backup to clipboard.".to_owned()));
        } else {
            notifications::show(report("Failed to copy backup to clipboard.".to_owned()));
        }
    });
}

// Parsed JSON takes many times the file's size in memory.
pub(crate) const IMPORT_LIMIT: u64 = 8 << 20;

// The dialogs pump messages, so they run off the GPUI thread.
// Plugins is every setting, All adds the CSS and plugin data.
fn import_all(_: &'static str) {
    import_settings(Scope::All, true, || {});
}

fn import_plugins(_: &'static str) {
    import_settings(Scope::Plugins, true, || {});
}

fn export_all(_: &'static str) {
    export_settings(Scope::All, false, |_| {});
}

fn export_plugins(_: &'static str) {
    export_settings(Scope::Plugins, false, |_| {});
}

pub(crate) fn import_settings(scope: Scope, notify: bool, done: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let Some(path) = pick(None) else { return done() };
        let mut bytes = Vec::new();
        let json = std::fs::File::open(&path)
            .and_then(|file| file.take(IMPORT_LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|err| err.to_string())
            .and_then(|read| match read as u64 > IMPORT_LIMIT {
                true => Err("that file is too large to be a settings backup".to_owned()),
                false => serde_json::from_slice(&bytes).map_err(|err| err.to_string()),
            });
        let imported = json.and_then(|json| import_json(json, scope));
        finish_import(imported, notify);
        done();
    });
}

pub(crate) fn export_settings(scope: Scope, minify: bool, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    std::thread::spawn(move || {
        if let Err(unknown) = settings_model::known() {
            notifications::show_with_kind(report(unknown.to_owned()), 3);
            return done(Err(unknown.to_owned()));
        }
        let name = match scope {
            Scope::All => "all",
            Scope::Plugins => "plugins",
            Scope::Css => "css",
            Scope::DataStore => "datastore",
        };
        let Some(path) = pick(Some(name)) else {
            return done(Ok(()));
        };
        let text = build_export(scope, minify);
        match std::fs::write(&path, text) {
            Ok(()) => {
                report(format!("Exported to {}.", path.display()));
                done(Ok(()));
            }
            Err(err) => {
                report(format!("Export failed: {err}"));
                notifications::show("Failed to export settings, check console");
                done(Err(format!("Export failed: {err}")));
            }
        }
    });
}

pub fn render(g: &Gpui) -> Div {
    let status = STATUS.lock().ok().and_then(|status| status.clone());
    let heading = |title, text| g.heading(SharedString::new(title), SharedString::new(text));
    let row = || {
        g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, 8.0);
            style.put(style.layout.flex_wrap, 1u8);
        })
    };
    let mut page = g.child(
        g.stack(16.0),
        heading(
            "Backup & Restore",
            "Import and export your Kittycord settings as a JSON file or via the clipboard. This allows you to easily transfer your settings to another device, or recover them after reinstalling Kittycord or Discord.",
        ),
    );
    let warning = g.rich_text(
        &[(
            "Importing a settings backup will overwrite your current settings. Make sure to export a backup first if you want to keep your current configuration.",
            None,
        )],
        14.0,
        YELLOW,
        |_| {},
    );
    page = g.child(page, g.notice("icons/Warning.svg", YELLOW, warning));
    page = g.child(
        page,
        heading(
            "What's included in a backup",
            "• Plugin Settings & Enabled Plugins\n• Kittycord Client Preferences, QuickCSS & Plugin Data (All Settings)",
        ),
    );
    if RESTART.load(Ordering::Relaxed) {
        let banner = g.child(
            g.card(8.0, 12.0, SURFACE, true),
            g.text("Restart required to apply imported settings.", 14.0, 600.0, TEXT),
        );
        let banner = g.child(banner, g.button(row(), "Restart Now", PRIMARY, relaunch::request));
        page = g.child(page, banner);
    }
    page = g.child(page, g.divider());
    page = g.child(
        page,
        heading(
            "Import Settings",
            "Select a previously exported settings file or paste from your clipboard to restore your configuration. This will replace all your current settings with the ones from the backup.",
        ),
    );
    let import = g.button_for(
        row(),
        "Import All Settings",
        "Import All Settings",
        SECONDARY,
        import_all,
    );
    let import = g.button_for(import, "Import Plugins", "Import Plugins", PRIMARY, import_plugins);
    let import = g.button_for(
        import,
        "Restore from Clipboard",
        "Restore from Clipboard",
        SECONDARY,
        import_clipboard,
    );
    page = g.child(page, import);
    page = g.child(page, g.divider());
    page = g.child(
        page,
        heading(
            "Export Settings",
            "Download your current settings as a backup file or copy them to the clipboard. You can export everything at once, or choose to export only specific parts of your configuration.",
        ),
    );
    let export = g.button_for(
        row(),
        "Export All Settings",
        "Export All Settings",
        SECONDARY,
        export_all,
    );
    let export = g.button_for(export, "Export Plugins", "Export Plugins", PRIMARY, export_plugins);
    let export = g.button_for(
        export,
        "Copy Backup to Clipboard",
        "Copy Backup to Clipboard",
        SECONDARY,
        copy_backup_clipboard,
    );
    page = g.child(page, export);
    if let Some(status) = status {
        page = g.child(page, g.text(&status, 14.0, 0.0, MUTED));
    }
    g.center(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plugins_scope_holds_every_setting_like_equicord() {
        let all: Vec<String> = keys(Scope::All, None).into_iter().map(|(key, _)| key).collect();
        let plugins: Vec<String> = keys(Scope::Plugins, None).into_iter().map(|(key, _)| key).collect();
        for toggle in &TOGGLES {
            assert!(all.iter().any(|key| key == toggle.key), "{}", toggle.key);
        }
        assert_eq!(all, plugins);
    }
}
