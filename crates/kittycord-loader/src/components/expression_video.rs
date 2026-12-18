//! Load emoji artwork and convert video favourites off the picker render thread.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Mutex, OnceLock,
        mpsc::{self, SyncSender},
    },
};

const MAX_PREVIEWS: usize = 128;
const MAX_VIDEO_PREVIEWS: usize = 32;
const MAX_EMOJI_BYTES: usize = 32 * 1024;
const EMOJI_ASSETS: &str = "https://cdn.jsdelivr.net/gh/jdecked/twemoji@v16.0.1/assets/72x72/";
const MAX_VIDEO_BYTES: usize = 8 * 1024 * 1024;
static PREVIEWS: Mutex<Option<HashMap<String, Option<&'static str>>>> = Mutex::new(None);
static WORKER: OnceLock<Option<SyncSender<String>>> = OnceLock::new();

pub(super) fn emoji_preview(emoji: &str) -> Option<&'static str> {
    if emoji.len() > 128 || emoji.is_ascii() {
        return None;
    }
    let mut code = String::new();
    let joined = emoji.contains('\u{200d}');
    for character in emoji.chars().filter(|&ch| joined || ch != '\u{fe0f}') {
        use std::fmt::Write as _;
        if !code.is_empty() {
            code.push('-');
        }
        write!(code, "{:x}", character as u32).ok()?;
    }
    if code.is_empty() {
        return None;
    }
    enqueue(&format!("{EMOJI_ASSETS}{code}.png"), false)
}

pub(super) fn preview(url: &str) -> Option<&'static str> {
    if !allowed(url) {
        return None;
    }
    enqueue(url, true)
}

fn enqueue(url: &str, video: bool) -> Option<&'static str> {
    let mut cache = PREVIEWS.lock().unwrap_or_else(|err| err.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(asset) = cache.get(url) {
        return *asset;
    }
    if cache.len() >= MAX_PREVIEWS
        || (video && cache.keys().filter(|url| !url.starts_with(EMOJI_ASSETS)).count() >= MAX_VIDEO_PREVIEWS)
    {
        return None;
    }
    let worker = WORKER.get_or_init(|| {
        let converter = find_converter();
        let (tx, rx) = mpsc::sync_channel::<String>(MAX_PREVIEWS);
        std::thread::Builder::new()
            .name("equicord-expression-previews".to_owned())
            .spawn(move || {
                while let Ok(url) = rx.recv() {
                    let asset = if url.starts_with(EMOJI_ASSETS) {
                        load_emoji(&url)
                    } else {
                        converter.as_deref().and_then(|converter| convert(converter, &url))
                    };
                    let mut cache = PREVIEWS.lock().unwrap_or_else(|err| err.into_inner());
                    if let Some(slot) = cache.as_mut().and_then(|cache| cache.get_mut(&url)) {
                        *slot = asset;
                    }
                    drop(cache);
                    super::redraw();
                }
            })
            .ok()?;
        Some(tx)
    });
    if worker.as_ref().is_some_and(|tx| tx.try_send(url.to_owned()).is_ok()) {
        cache.insert(url.to_owned(), None);
    }
    None
}

fn allowed(url: &str) -> bool {
    let Some((authority, _)) = url.strip_prefix("https://").and_then(|rest| rest.split_once('/')) else {
        return false;
    };
    matches!(
        authority,
        "static.klipy.com" | "cdn.discordapp.com" | "media.discordapp.net"
    ) && matches!(
        url.split(['?', '#']).next().and_then(|s| s.rsplit_once('.')),
        Some((_, "mp4" | "webm"))
    )
}

fn find_converter() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(name))
        .find(|path| path.is_file())
}

fn load_emoji(url: &str) -> Option<&'static str> {
    let data = download(url, MAX_EMOJI_BYTES)?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let name = url.strip_prefix(EMOJI_ASSETS)?;
    let asset = super::gpui::interned_asset(&format!("equicord/expression/emoji/{name}")).ok()?;
    crate::components::artwork::add(asset, data);
    Some(asset)
}

#[cfg(windows)]
fn download(url: &str, max_bytes: usize) -> Option<Vec<u8>> {
    use std::os::windows::process::CommandExt;

    // This worker only receives the allowlisted media URLs above. Using the system
    // client keeps preview downloads independent of Discord's internal request ABI.
    let curl = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join("System32")
        .join("curl.exe");
    let limit = max_bytes.to_string();
    let result = Command::new(curl)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .args([
            "-q",
            "--fail",
            "--silent",
            "--proto",
            "=https",
            "--max-time",
            "15",
            "--max-filesize",
            &limit,
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (result.status.success() && result.stdout.len() <= max_bytes).then_some(result.stdout)
}

#[cfg(not(windows))]
fn download(url: &str, max_bytes: usize) -> Option<Vec<u8>> {
    crate::api::rest::download_https(url).filter(|bytes| bytes.len() <= max_bytes)
}

fn convert(converter: &std::path::Path, url: &str) -> Option<&'static str> {
    let data = download(url, MAX_VIDEO_BYTES)?;
    if data.is_empty() || data.len() > MAX_VIDEO_BYTES {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    let id = hasher.finish();
    let container = if url.split(['?', '#']).next()?.ends_with(".webm") {
        "matroska"
    } else {
        "mov"
    };
    let directory = crate::home().join("cache");
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join(format!("expression-{}-{id:x}.video", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    let written = file.write_all(&data);
    drop(file);
    let result = written.ok().and_then(|_| {
        let mut command = Command::new(converter);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command
            .env_remove("DYLD_INSERT_LIBRARIES")
            .env_remove("LD_PRELOAD")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-protocol_whitelist",
                "file,pipe",
                "-f",
                container,
                "-i",
            ])
            .arg(&path)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-t",
                "3",
                "-vf",
                "fps=10,scale=144:144:force_original_aspect_ratio=decrease",
                "-loop",
                "0",
                "-f",
                "gif",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
    });
    let _ = std::fs::remove_file(&path);
    let gif = result
        .filter(|out| out.status.success() && out.stdout.starts_with(b"GIF89a"))?
        .stdout;
    let asset = super::gpui::interned_asset(&format!("equicord/expression/{id:x}.gif")).ok()?;
    crate::components::artwork::add(asset, gif);
    Some(asset)
}
