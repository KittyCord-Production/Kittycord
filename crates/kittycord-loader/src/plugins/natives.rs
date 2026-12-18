// Rust functions TS plugins can call through equicord.native.

use std::collections::BTreeMap;
use std::sync::RwLock;

use serde_json::Value;

type Native = fn(&Value) -> Result<Value, String>;

static NATIVES: RwLock<BTreeMap<&'static str, Native>> = RwLock::new(BTreeMap::new());

fn clean_cmd(program: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.env_remove("DYLD_INSERT_LIBRARIES").env_remove("LD_PRELOAD");
    cmd
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn register(name: &'static str, native: Native) {
    if let Ok(mut natives) = NATIVES.write() {
        natives.insert(name, native);
    }
}

pub fn names() -> Vec<&'static str> {
    NATIVES
        .read()
        .map(|natives| natives.keys().copied().collect())
        .unwrap_or_default()
}

pub fn call(name: &str, args: &Value) -> Result<Value, String> {
    let native = NATIVES.read().ok().and_then(|natives| natives.get(name).copied());
    native.ok_or_else(|| format!("{name} is not available"))?(args)
}

fn speak(args: &Value) -> Result<Value, String> {
    let raw = args[0].as_str().ok_or("speak expects a text string")?;
    let text: String = raw.chars().filter(|c| !c.is_control() || *c == ' ').take(400).collect();
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let rate = args[1].as_f64().unwrap_or(1.0).clamp(0.25, 4.0);
    let volume = args[2].as_f64().unwrap_or(1.0).clamp(0.0, 1.0);
    if volume <= 0.0 {
        return Ok(Value::Null);
    }
    let voice = args[3]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = volume;
            let wpm = (rate * 180.0).round().clamp(60.0, 500.0) as u32;
            let mut cmd = clean_cmd("/usr/bin/say");
            cmd.arg("-r").arg(wpm.to_string());
            if let Some(v) = voice {
                cmd.arg("-v").arg(v);
            }
            let _ = cmd
                .arg("--")
                .arg(&text)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(target_os = "linux")]
        {
            let _ = (rate, voice);
            let spd_vol = (volume * 200.0 - 100.0).round().clamp(-100.0, 100.0) as i32;
            let _ = clean_cmd("spd-say")
                .arg(format!("--volume={spd_vol}"))
                .arg("--")
                .arg(&text)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(windows)]
        {
            let sapi_rate = ((rate - 1.0) * 5.0).round().clamp(-10.0, 10.0) as i32;
            let sapi_vol = (volume * 100.0).round().clamp(0.0, 100.0) as u32;
            let _ = clean_cmd("powershell.exe")
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = [int]$env:EQ_TTS_RATE; $s.Volume = [int]$env:EQ_TTS_VOL; if ($env:EQ_TTS_VOICE) { try { $s.SelectVoice($env:EQ_TTS_VOICE) } catch {} }; $s.Speak($env:EQ_TTS_TEXT)",
                ])
                .env("EQ_TTS_TEXT", &text)
                .env("EQ_TTS_RATE", sapi_rate.to_string())
                .env("EQ_TTS_VOL", sapi_vol.to_string())
                .env("EQ_TTS_VOICE", voice.unwrap_or_default())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    });
    Ok(Value::Null)
}

fn open_external(args: &Value) -> Result<Value, String> {
    let url = args[0]
        .as_str()
        .ok_or("openExternal expects a URL string")?
        .trim()
        .to_owned();
    if url.is_empty() || url.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) {
        return Err("openExternal URL contains invalid characters".to_owned());
    }
    let valid_scheme = if let Some((scheme, rest)) = url.split_once("://") {
        !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && !rest.is_empty()
            && matches!(
                scheme.to_ascii_lowercase().as_str(),
                "http"
                    | "https"
                    | "discord"
                    | "steam"
                    | "tidal"
                    | "mpv-handler"
                    | "spotify"
                    | "mailto"
                    | "com.epicgames.launcher"
                    | "itunes"
                    | "vrcx"
                    | "tg"
            )
    } else if let Some((scheme, rest)) = url.split_once(':') {
        !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && !rest.is_empty()
            && scheme.eq_ignore_ascii_case("mailto")
    } else {
        false
    };
    if !valid_scheme {
        return Err("openExternal requires a URL with an allowed scheme".to_owned());
    }
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            // Keep discord:// deep links inside the running Phoenix .app bundle instead of
            // letting LaunchServices route them to Discord Stable.
            let mut cmd = clean_cmd("/usr/bin/open");
            if url.to_ascii_lowercase().starts_with("discord://")
                && let Ok(exe) = std::env::current_exe()
                && let Some(app_bundle) = exe
                    .parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.parent())
                    .filter(|p| p.extension().is_some_and(|e| e == "app"))
            {
                cmd.arg("-a").arg(app_bundle);
            }
            let _ = cmd
                .arg(&url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(target_os = "linux")]
        {
            let _ = clean_cmd("xdg-open")
                .arg(&url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(windows)]
        {
            let _ = clean_cmd("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", &url])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    });
    Ok(Value::Null)
}

fn copy_to_clipboard(args: &Value) -> Result<Value, String> {
    use std::io::Write;
    let text = args[0].as_str().ok_or("copyToClipboard expects a string")?;

    let try_pipe = |program: &str, cmd_args: &[&str]| -> bool {
        let Ok(mut child) = clean_cmd(program)
            .args(cmd_args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        child.wait().is_ok_and(|s| s.success())
    };

    #[cfg(target_os = "macos")]
    let ok = try_pipe("/usr/bin/pbcopy", &[]);
    #[cfg(windows)]
    let ok = try_pipe("clip.exe", &[]);
    #[cfg(target_os = "linux")]
    let ok = try_pipe("wl-copy", &[]) || try_pipe("xclip", &["-selection", "clipboard"]);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    let ok = {
        let _ = (&try_pipe, text);
        false
    };

    Ok(Value::Bool(ok))
}

fn read_clipboard(_args: &Value) -> Result<Value, String> {
    let try_read = |program: &str, cmd_args: &[&str]| -> Option<String> {
        let out = clean_cmd(program)
            .args(cmd_args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };

    #[cfg(target_os = "macos")]
    let text = try_read("/usr/bin/pbpaste", &[]);
    #[cfg(windows)]
    let text = try_read(
        "powershell.exe",
        &["-NoProfile", "-WindowStyle", "Hidden", "-Command", "Get-Clipboard -Raw"],
    );
    #[cfg(target_os = "linux")]
    let text = try_read("wl-paste", &["-n"]).or_else(|| try_read("xclip", &["-selection", "clipboard", "-o"]));
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    let text = {
        let _ = try_read;
        None::<String>
    };

    Ok(Value::String(text.unwrap_or_default()))
}

fn list_plugin_settings(_args: &Value) -> Result<Value, String> {
    let catalog = crate::plugins::all()
        .into_iter()
        .map(|plugin| {
            let settings: Vec<_> = plugin
                .settings
                .iter()
                .filter(|setting| !setting.hidden)
                .filter_map(|setting| setting.key.rsplit_once('.').map(|(_, key)| key))
                .collect();
            (plugin.name.to_owned(), serde_json::json!(settings))
        })
        .collect();
    Ok(Value::Object(catalog))
}

pub(crate) fn get_debug_info(_args: &Value) -> Result<Value, String> {
    let all = crate::plugins::all();
    let enabled: Vec<&str> = all.iter().filter(|p| p.enabled()).map(|p| p.name).collect();
    let userplugins: Vec<&str> = all.iter().filter(|p| p.userplugin).map(|p| p.name).collect();
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "unknown".to_owned());
    let version = env!("CARGO_PKG_VERSION");
    let git_hash = option_env!("KITTYCORD_GIT_HASH").unwrap_or("unknown");
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let extension_counts = crate::plugin_api::extensions::counts();
    let badge_count = crate::plugin_api::badges::list_plugin_badges()
        .as_array()
        .map_or(0, Vec::len);
    let notice_count = crate::plugin_api::notices::list().as_array().map_or(0, Vec::len);
    let style_count = crate::api::styles::list_styles().as_array().map_or(0, Vec::len);
    let command_count = crate::plugin_api::commands::list().as_array().map_or(0, Vec::len);
    let summary = format!(
        "**Kittycord {version}** (`{git_hash}`) on `{os}/{arch}` ({exe})\n\
         Plugins: {}/{} enabled ({} userplugin(s))\n\
         Active registrations: {} command(s), {} badge(s), {} style(s), {} notice(s)",
        enabled.len(),
        all.len(),
        userplugins.len(),
        command_count,
        badge_count,
        style_count,
        notice_count,
    );
    Ok(serde_json::json!({
        "equicordVersion": version,
        "gitHash": git_hash,
        "os": os,
        "arch": arch,
        "exe": exe,
        "totalPlugins": all.len(),
        "enabledCount": enabled.len(),
        "enabledPlugins": enabled,
        "userplugins": userplugins,
        "extensionCounts": extension_counts,
        "badgeCount": badge_count,
        "noticeCount": notice_count,
        "styleCount": style_count,
        "commandCount": command_count,
        "summary": summary,
    }))
}

fn spawn_mpv(args: &Value) -> Result<Value, String> {
    let url = args[0]
        .as_str()
        .ok_or("spawnMpv expects a URL string")?
        .trim()
        .to_owned();
    if !url.starts_with("https://") {
        return Err("spawnMpv only allows https:// URLs".to_owned());
    }
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin/mpv", "/usr/local/bin/mpv", "mpv"]
    } else {
        &["mpv"]
    };
    for bin in candidates {
        if bin.starts_with('/') && !std::path::Path::new(bin).exists() {
            continue;
        }
        if let Ok(mut child) = clean_cmd(bin)
            .arg("--")
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

fn sanitize_download_filename(raw: &str) -> String {
    let base = raw.split(['/', '\\']).next_back().unwrap_or(raw);
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(180)
        .collect();
    let trimmed = clean.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        "download".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn download_to_downloads(args: &Value) -> Result<Value, String> {
    let url = args[0]
        .as_str()
        .ok_or("downloadToDownloads expects a URL string")?
        .trim()
        .to_owned();
    if !url.starts_with("https://") {
        return Err("downloadToDownloads only allows https:// URLs".to_owned());
    }
    let hint = args[1]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(sanitize_download_filename)
        .unwrap_or_else(|| {
            let path_part = url.split(['?', '#']).next().unwrap_or(&url);
            sanitize_download_filename(path_part.rsplit('/').next().unwrap_or("download"))
        });
    let downloads_dir = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
        .ok_or("Could not resolve home directory")?
        .join("Downloads");
    std::thread::spawn(move || {
        let Some(bytes) = crate::api::rest::download_https(&url) else {
            return;
        };
        if bytes.is_empty() || std::fs::create_dir_all(&downloads_dir).is_err() {
            return;
        }
        let mut dest = downloads_dir.join(&hint);
        if dest.exists() {
            let stem = dest
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("download")
                .to_owned();
            let ext = dest.extension().and_then(|e| e.to_str()).map(str::to_owned);
            for i in 1..=999 {
                let candidate = match &ext {
                    Some(e) => format!("{stem} ({i}).{e}"),
                    None => format!("{stem} ({i})"),
                };
                let p = downloads_dir.join(candidate);
                if !p.exists() {
                    dest = p;
                    break;
                }
            }
        }
        let _ = std::fs::write(&dest, bytes);
    });
    Ok(Value::Bool(true))
}

fn show_item_in_folder(args: &Value) -> Result<Value, String> {
    let raw = args[0].as_str().ok_or("showItemInFolder expects a path string")?.trim();
    let path = std::path::PathBuf::from(raw);
    if !path.is_absolute() || !path.exists() {
        return Ok(Value::Bool(false));
    }
    let Ok(path) = std::fs::canonicalize(&path) else {
        return Ok(Value::Bool(false));
    };
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
        .and_then(|h| std::fs::canonicalize(h).ok());
    let equicord_home = std::fs::canonicalize(crate::home()).ok();
    let allowed = home.as_ref().is_some_and(|h| path.starts_with(h))
        || equicord_home.as_ref().is_some_and(|h| path.starts_with(h));
    if !allowed {
        return Err("showItemInFolder only allows paths inside your home directory".to_owned());
    }
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let _ = clean_cmd("/usr/bin/open")
                .arg("-R")
                .arg(&path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(windows)]
        {
            let _ = clean_cmd("explorer.exe")
                .arg(format!("/select,{}", path.display()))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(target_os = "linux")]
        {
            if let Some(parent) = path.parent() {
                let _ = clean_cmd("xdg-open")
                    .arg(parent)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
    });
    Ok(Value::Bool(true))
}

#[cfg(target_os = "macos")]
fn resolve_time_zone(args: &Value) -> Result<Value, String> {
    use core::ffi::c_void;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const CF_EPOCH_OFFSET_SECS: f64 = 978_307_200.0; // 2001-01-01T00:00:00Z - 1970-01-01T00:00:00Z

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external: u8,
        ) -> *const c_void;
        fn CFStringGetCString(s: *const c_void, buf: *mut u8, buf_size: isize, encoding: u32) -> u8;
        fn CFTimeZoneCreateWithName(alloc: *const c_void, name: *const c_void, try_abbrev: u8) -> *const c_void;
        fn CFTimeZoneCopyDefault() -> *const c_void;
        fn CFTimeZoneGetName(tz: *const c_void) -> *const c_void;
        fn CFTimeZoneGetSecondsFromGMT(tz: *const c_void, at: f64) -> f64;
        fn CFTimeZoneCopyAbbreviation(tz: *const c_void, at: f64) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    unsafe fn cf_to_string(cf_str: *const c_void) -> Option<String> {
        if cf_str.is_null() {
            return None;
        }
        let mut buf = [0u8; 128];
        if CFStringGetCString(cf_str, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) != 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            std::str::from_utf8(&buf[..len]).ok().map(str::to_owned)
        } else {
            None
        }
    }

    let zone_arg = args[0].as_str().map(str::trim).filter(|s| !s.is_empty());
    let epoch_ms = args[1].as_f64().unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    });
    let cf_at = (epoch_ms / 1000.0) - CF_EPOCH_OFFSET_SECS;

    // SAFETY: CoreFoundation functions validate null arguments and return owned CF objects released below.
    unsafe {
        let tz = if let Some(name) = zone_arg {
            let cf_name = CFStringCreateWithBytes(
                core::ptr::null(),
                name.as_ptr(),
                name.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            );
            if cf_name.is_null() {
                return Ok(serde_json::json!({ "valid": false }));
            }
            let tz = CFTimeZoneCreateWithName(core::ptr::null(), cf_name, 1);
            CFRelease(cf_name);
            tz
        } else {
            CFTimeZoneCopyDefault()
        };
        if tz.is_null() {
            return Ok(serde_json::json!({ "valid": false }));
        }
        let offset_secs = CFTimeZoneGetSecondsFromGMT(tz, cf_at);
        let canonical = cf_to_string(CFTimeZoneGetName(tz)).unwrap_or_else(|| "UTC".to_owned());
        let cf_abbr = CFTimeZoneCopyAbbreviation(tz, cf_at);
        let abbr = cf_to_string(cf_abbr).unwrap_or_default();
        if !cf_abbr.is_null() {
            CFRelease(cf_abbr);
        }
        CFRelease(tz);
        Ok(serde_json::json!({
            "valid": true,
            "timeZone": canonical,
            "offsetSeconds": offset_secs.round() as i64,
            "abbreviation": abbr,
        }))
    }
}

#[cfg(not(target_os = "macos"))]
fn resolve_time_zone(args: &Value) -> Result<Value, String> {
    let zone = args[0].as_str().map(str::trim).unwrap_or("UTC");
    if zone.is_empty() || zone.eq_ignore_ascii_case("UTC") || zone.eq_ignore_ascii_case("GMT") {
        return Ok(serde_json::json!({
            "valid": true,
            "timeZone": "UTC",
            "offsetSeconds": 0,
            "abbreviation": "UTC",
        }));
    }
    Ok(serde_json::json!({ "valid": false }))
}

#[cfg(any(windows, target_os = "macos"))]
fn toggle_devtools(_args: &Value) -> Result<Value, String> {
    Ok(Value::Bool(crate::plugins::devtools::toggle()))
}

fn relaunch(_args: &Value) -> Result<Value, String> {
    #[cfg(windows)]
    {
        use crate::plugin_api::notifications::{self, AppRefusal};

        notifications::on_app(|_| crate::patches::relaunch::request()).map_err(|refusal| match refusal {
            AppRefusal::NotHooked => "relaunch: the main thread hook is not installed".to_owned(),
            AppRefusal::Full => "relaunch: too many tasks are waiting for the main thread".to_owned(),
        })?;
        notifications::wake();
    }
    #[cfg(not(windows))]
    crate::patches::relaunch::request();
    Ok(Value::Null)
}

fn get_spotify_state(_args: &Value) -> Result<Value, String> {
    Ok(crate::plugin_api::user_area::spotify_state_json())
}

fn set_music_lyrics(args: &Value) -> Result<Value, String> {
    crate::plugin_api::user_area::set_music_lyrics(&args[0]);
    Ok(Value::Bool(true))
}

fn set_external_music_state(args: &Value) -> Result<Value, String> {
    crate::plugin_api::user_area::set_external_music_state(&args[0]);
    Ok(Value::Bool(true))
}

pub fn register_os() {
    register("speak", speak);
    register("openExternal", open_external);
    register("spawnMpv", spawn_mpv);
    register("downloadToDownloads", download_to_downloads);
    register("showItemInFolder", show_item_in_folder);
    register("copyToClipboard", copy_to_clipboard);
    register("readClipboard", read_clipboard);
    register("getDebugInfo", get_debug_info);
    register("relaunch", relaunch);
    register("listPluginSettings", list_plugin_settings);
    register("resolveTimeZone", resolve_time_zone);
    register("getSpotifyState", get_spotify_state);
    register("setMusicLyrics", set_music_lyrics);
    register("setExternalMusicState", set_external_music_state);
    #[cfg(any(windows, target_os = "macos"))]
    register("toggleDevTools", toggle_devtools);
}
