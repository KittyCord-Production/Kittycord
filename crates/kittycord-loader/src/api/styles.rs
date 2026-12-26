// QuickCSS, local Themes, online Theme links, built-in Theme presets, CSS variable
// parser, and plugin stylesheet registry matching Equicord's @api/Styles & @api/Themes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::api::settings_model;
use crate::home;
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};

pub(crate) use super::theme_options as options;

const MAX_CSS_BYTES: usize = 2 << 20;
const MAX_SYNCED_URLS: usize = 64;
pub const ENABLED_THEMES_KEY: &str = "enabledThemes";
pub const ENABLED_THEME_LINKS_KEY: &str = "enabledThemeLinks";
pub const THEME_LINKS_KEY: &str = "themeLinks";
pub const OVERLAY_KEY: &str = "themeOverlay";
const ACTIVATION_MODES_KEY: &str = "themeActivationModes";

#[derive(Clone, Debug)]
struct PluginStyle {
    owner: String,
    id: String,
    css: String,
    enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeMeta {
    pub file: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub version: String,
    pub source: String,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
struct ThemePreset {
    file: &'static str,
    css: &'static str,
    marker: &'static str,
}

const PRESET_MARKERS: [&str; 2] = [".equicord-presets-v1", ".kittycord-presets-v2"];

const PRESETS: [ThemePreset; 7] = [
    ThemePreset {
        file: "midnight.theme.css",
        css: "/**\n * @name Midnight\n * @author Kittycord\n * @version 1.0.0\n * @description Deep obsidian dark theme with soft blurple accents.\n */\n:root {\n  --background-primary: #111218;\n  --background-secondary: #0d0e13;\n  --background-tertiary: #090a0e;\n  --brand-500: #5865f2;\n  --text-normal: #e6e8f0;\n  --text-muted: #9aa0b4;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "catppuccin-mocha.theme.css",
        css: "/**\n * @name Catppuccin Mocha\n * @author Catppuccin\n * @version 1.0.0\n * @description Soothing pastel dark theme with lavender & mauve highlights.\n */\n:root {\n  --background-primary: #1e1e2e;\n  --background-secondary: #181825;\n  --background-tertiary: #11111b;\n  --brand-500: #cba6f7;\n  --text-normal: #cdd6f4;\n  --text-muted: #a6adc8;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "dracula.theme.css",
        css: "/**\n * @name Dracula\n * @author Dracula\n * @version 1.0.0\n * @description Classic dark theme with vivid purple and cyan accents.\n */\n:root {\n  --background-primary: #282a36;\n  --background-secondary: #21222c;\n  --background-tertiary: #191a21;\n  --brand-500: #bd93f9;\n  --text-normal: #f8f8f2;\n  --text-muted: #6272a4;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "nord.theme.css",
        css: "/**\n * @name Nord\n * @author Arctic Ice Studio\n * @version 1.0.0\n * @description Arctic, north-bluish palette with frost cyan accents.\n */\n:root {\n  --background-primary: #2e3440;\n  --background-secondary: #272c36;\n  --background-tertiary: #20242d;\n  --brand-500: #88c0d0;\n  --text-normal: #eceff4;\n  --text-muted: #d8dee9;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "rose-pine.theme.css",
        css: "/**\n * @name Rose Pine\n * @author Rose Pine\n * @version 1.0.0\n * @description All natural pine, faux fur and a bit of soho vibes.\n */\n:root {\n  --background-primary: #191724;\n  --background-secondary: #1f1d2e;\n  --background-tertiary: #14121e;\n  --brand-500: #ebbcba;\n  --text-normal: #e0def4;\n  --text-muted: #908caa;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "amoled-dark.theme.css",
        css: "/**\n * @name AMOLED Dark\n * @author Kittycord\n * @version 1.0.0\n * @description True pitch-black backgrounds crafted for OLED displays.\n */\n:root {\n  --background-primary: #000000;\n  --background-secondary: #050507;\n  --background-tertiary: #000000;\n  --brand-500: #5865f2;\n  --text-normal: #f2f3f5;\n  --text-muted: #949ba4;\n}\n",
        marker: ".equicord-presets-v1",
    },
    ThemePreset {
        file: "kittycord-candy.theme.css",
        css: "/**\n * @name Kittycord Candy\n * @author Kittycord\n * @version 1.0.0\n * @description The Kittycord look in deep plum and candy pink.\n */\n:root {\n  --background-primary: #1f1319;\n  --background-secondary: #190f15;\n  --background-secondary-alt: #190f15;\n  --background-tertiary: #110a0e;\n  --background-floating: #190f15;\n  --background-modifier-accent: #402835;\n  --channeltextarea-background: #271721;\n  --brand-500: #ff5fa6;\n  --header-primary: #ffffff;\n  --header-secondary: #d6a4c0;\n  --text-normal: #f3e6ee;\n  --text-muted: #9a7389;\n  --text-link: #ff8ac4;\n  --interactive-normal: #d6a4c0;\n}\n",
        marker: ".kittycord-presets-v2",
    },
];

#[derive(Clone, Debug, Default)]
pub struct ThemePalette {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub bg_rgb: Option<[f32; 3]>,
    pub bg_primary_rgb: Option<[f32; 3]>,
    pub bg_secondary_rgb: Option<[f32; 3]>,
    pub bg_tertiary_rgb: Option<[f32; 3]>,
    pub surface_rgb: Option<[f32; 3]>,
    pub border_rgb: Option<[f32; 3]>,
    pub header_rgb: Option<[f32; 3]>,
    pub accent_rgb: Option<[f32; 3]>,
    pub text_rgb: Option<[f32; 3]>,
    pub muted_rgb: Option<[f32; 3]>,
    /// Every variable holding a colour, by name without the dashes, as RGBA.
    pub tokens: Vec<(String, u32)>,
    pub font_ui: Option<String>,
    pub font_code: Option<String>,
    pub background_image: Option<String>,
}

static PLUGIN_STYLES: RwLock<Vec<PluginStyle>> = RwLock::new(Vec::new());
static ONLINE_CACHE: RwLock<BTreeMap<String, String>> = RwLock::new(BTreeMap::new());
static THEME_REV: AtomicU64 = AtomicU64::new(1);
static HOST_LIGHT_MODE: AtomicBool = AtomicBool::new(false);
static ONLINE_SYNC_RUNNING: AtomicBool = AtomicBool::new(false);
static ONLINE_SYNC_PENDING: AtomicBool = AtomicBool::new(false);
static SETTINGS_LISTENER_REGISTERED: AtomicBool = AtomicBool::new(false);
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn on_style_setting_change(key: &str) {
    if matches!(
        key,
        "useQuickCss"
            | ENABLED_THEMES_KEY
            | ENABLED_THEME_LINKS_KEY
            | THEME_LINKS_KEY
            | ACTIVATION_MODES_KEY
            | OVERLAY_KEY
    ) {
        themes_changed();
    }
}

pub(super) fn themes_changed() {
    bump_theme_revision();
    crate::patches::font_loader::theme_changed();
    crate::bridge::dispatch_event("equicord:themes-change", Value::Null);
}

fn ensure_settings_listener() {
    if !SETTINGS_LISTENER_REGISTERED.load(Ordering::Acquire)
        && !SETTINGS_LISTENER_REGISTERED.swap(true, Ordering::AcqRel)
    {
        settings_model::on_change(on_style_setting_change);
    }
}

pub fn host_light_mode() -> bool {
    HOST_LIGHT_MODE.load(Ordering::Acquire)
}

pub fn set_host_light_mode(is_light: bool) {
    if HOST_LIGHT_MODE.swap(is_light, Ordering::AcqRel) != is_light {
        themes_changed();
    }
}

pub fn theme_revision() -> u64 {
    ensure_settings_listener();
    THEME_REV.load(Ordering::Acquire)
}

pub fn bump_theme_revision() {
    THEME_REV.fetch_add(1, Ordering::AcqRel);
}

pub fn quick_css_file_path() -> PathBuf {
    home().join("settings").join("quickCss.css")
}

pub fn themes_dir_path() -> PathBuf {
    home().join("themes")
}

fn online_cache_dir() -> PathBuf {
    home().join("cache").join("themes")
}

fn url_cache_file(url: &str) -> PathBuf {
    let h = fnv1a_64(FNV1A_64_OFFSET, url.as_bytes());
    online_cache_dir().join(format!("{h:016x}.css"))
}

fn sanitize_theme_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err("invalid theme filename".to_owned());
    }
    let clean = if trimmed.ends_with(".css") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.theme.css")
    };
    Ok(clean)
}

pub fn get_quick_css() -> String {
    fs::read_to_string(quick_css_file_path()).unwrap_or_default()
}

pub fn set_quick_css(css: &str) -> Result<(), String> {
    if css.len() > MAX_CSS_BYTES {
        return Err("QuickCSS exceeds size limit".to_owned());
    }
    let path = quick_css_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("css.tmp");
    fs::write(&tmp, css).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    bump_theme_revision();
    Ok(())
}

pub fn prepare_themes_folder() -> std::io::Result<PathBuf> {
    static INITIALIZED: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let dir = themes_dir_path();
    let mut initialized = INITIALIZED.lock().unwrap_or_else(|e| e.into_inner());
    if initialized.as_ref() == Some(&dir) && dir.is_dir() {
        return Ok(dir);
    }
    fs::create_dir_all(&dir)?;
    for name in PRESET_MARKERS {
        let marker = dir.join(name);
        if marker.try_exists()? {
            continue;
        }
        for preset in PRESETS.iter().filter(|preset| preset.marker == name) {
            let path = dir.join(preset.file);
            match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    use std::io::Write;
                    if let Err(error) = file.write_all(preset.css.as_bytes()) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        fs::File::create(marker)?;
        bump_theme_revision();
    }
    *initialized = Some(dir.clone());
    Ok(dir)
}

pub fn list_themes() -> Vec<String> {
    let dir = prepare_themes_folder().unwrap_or_else(|_| themes_dir_path());
    let Ok(read) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.ends_with(".css") && entry.file_type().is_ok_and(|t| t.is_file())).then_some(name)
        })
        .collect();
    names.sort();
    names
}

pub fn read_theme(name: &str) -> Result<String, String> {
    let file = sanitize_theme_name(name)?;
    fs::read_to_string(themes_dir_path().join(file)).map_err(|e| e.to_string())
}

pub fn write_theme(name: &str, css: &str) -> Result<(), String> {
    if css.len() > MAX_CSS_BYTES {
        return Err("theme exceeds size limit".to_owned());
    }
    let file = sanitize_theme_name(name)?;
    let dir = themes_dir_path();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(file);
    let tmp = path.with_extension("css.tmp");
    fs::write(&tmp, css).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    bump_theme_revision();
    Ok(())
}

pub fn delete_theme(name: &str) -> Result<(), String> {
    let file = sanitize_theme_name(name)?;
    fs::remove_file(themes_dir_path().join(&file)).map_err(|e| e.to_string())?;
    set_theme_enabled(&file, false);
    set_activation_mode(&file, "always");
    bump_theme_revision();
    Ok(())
}

fn string_list(key: &str) -> Vec<String> {
    settings_model::with_read(|values| {
        values
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    })
}

// Links always hold a slash and local file names never do.
fn enabled_key(theme: &str) -> &'static str {
    if theme.contains('/') {
        ENABLED_THEME_LINKS_KEY
    } else {
        ENABLED_THEMES_KEY
    }
}

pub fn is_theme_enabled(theme: &str) -> bool {
    string_list(enabled_key(theme)).iter().any(|t| t == theme)
}

pub fn set_theme_enabled(theme: &str, enabled: bool) {
    ensure_settings_listener();
    settings_model::update(enabled_key(theme), |saved| {
        let mut list = saved.and_then(Value::as_array).cloned().unwrap_or_default();
        if list.iter().any(|t| t == theme) == enabled {
            return None;
        }
        if enabled {
            list.push(theme.into());
        } else {
            list.retain(|t| t != theme);
        }
        Some(Value::Array(list))
    });
}

pub fn activation_mode(theme: &str) -> &'static str {
    settings_model::with_read(
        |values| match values.get(ACTIVATION_MODES_KEY).and_then(|modes| modes[theme].as_str()) {
            Some("light") => "light",
            Some("dark") => "dark",
            _ => "always",
        },
    )
}

pub fn set_activation_mode(theme: &str, mode: &str) {
    ensure_settings_listener();
    settings_model::update(ACTIVATION_MODES_KEY, |saved| {
        let mut modes = saved.and_then(Value::as_object).cloned().unwrap_or_default();
        if mode == "always" {
            modes.remove(theme)?;
        } else {
            modes.insert(theme.to_owned(), mode.into());
        }
        Some(Value::Object(modes))
    });
}

// A sheet that starts with @light or @dark asks to be applied only then.
fn declared_mode(css: &str) -> Option<&'static str> {
    let css = strip_comments(css);
    let rule = css.trim_start_matches('\u{feff}').trim_start().strip_prefix('@')?;
    let name = rule.split(|c: char| !c.is_ascii_alphabetic()).next()?;
    ["light", "dark"]
        .into_iter()
        .find(|mode| name.eq_ignore_ascii_case(mode))
}

fn strip_comments(css: &str) -> String {
    let mut rest = css;
    let mut out = String::with_capacity(css.len());
    while let Some((before, after)) = rest.split_once("/*") {
        out.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    out
}

fn css_url(value: &str) -> Option<&str> {
    let value = value.trim_start();
    let value = value.strip_prefix("url(").unwrap_or(value).trim_start();
    let url = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split([')', ';', ' ', '\n']).next()?,
    };
    url.starts_with("https://").then_some(url)
}

// The https sheets a stylesheet pulls in with @import, in order.
fn imports(css: &str) -> Vec<String> {
    strip_comments(css)
        .split("@import")
        .skip(1)
        .filter_map(css_url)
        .map(str::to_owned)
        .collect()
}

// Imported sheets go first so the sheet importing them wins.
fn push_sheet(out: &mut String, css: &str, seen: &mut BTreeSet<String>) {
    for url in imports(css) {
        if seen.insert(url.clone())
            && let Some(imported) = cached_online_theme(&url)
        {
            push_sheet(out, &imported, seen);
        }
    }
    out.push_str(css);
    out.push('\n');
}

pub(super) fn link_url(link: &str) -> &str {
    link.strip_prefix("@light ")
        .or_else(|| link.strip_prefix("@dark "))
        .unwrap_or(link)
        .trim()
}

/// Parse BetterDiscord / Vencord / Equicord `/** @name ... @author ... */` header metadata.
pub fn parse_theme_meta(file: &str, css: &str) -> ThemeMeta {
    let mut meta = ThemeMeta {
        file: file.to_owned(),
        name: file
            .strip_suffix(".theme.css")
            .or_else(|| file.strip_suffix(".css"))
            .unwrap_or(file)
            .to_owned(),
        author: "Unknown".to_owned(),
        description: "Local CSS theme.".to_owned(),
        version: String::new(),
        source: String::new(),
        enabled: false,
    };
    if let Some(start) = css.find("/**")
        && let Some(end_rel) = css[start + 3..].find("*/")
    {
        let block = &css[start + 3..start + 3 + end_rel];
        for raw_line in block.lines() {
            let line = raw_line.trim().trim_start_matches('*').trim();
            let Some(rest) = line.strip_prefix('@') else {
                continue;
            };
            let Some((key, val)) = rest.split_once(char::is_whitespace) else {
                continue;
            };
            let val = val.trim();
            if val.is_empty() {
                continue;
            }
            match key.to_ascii_lowercase().as_str() {
                "name" => meta.name = val.to_owned(),
                "author" => meta.author = val.to_owned(),
                "description" => meta.description = val.to_owned(),
                "version" => meta.version = val.to_owned(),
                "source" | "website" if meta.source.is_empty() => meta.source = val.to_owned(),
                _ => {}
            }
        }
    }
    meta
}

pub fn list_theme_metas() -> Vec<ThemeMeta> {
    let mut metas: Vec<_> = list_themes()
        .into_iter()
        .map(|file| {
            let css = read_theme(&file).unwrap_or_default();
            parse_theme_meta(&file, &css)
        })
        .collect();

    for link in theme_links() {
        let url = link_url(&link);
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let name = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path);
        let css = cached_online_theme(url);
        let mut meta = parse_theme_meta(name, css.as_deref().unwrap_or(""));
        if css.is_none() {
            meta.description = "Waiting for the theme to download.".to_owned();
        }
        if !meta.source.starts_with("https://") {
            meta.source = url.to_owned();
        }
        meta.file = link;
        metas.push(meta);
    }
    for meta in &mut metas {
        meta.enabled = is_theme_enabled(&meta.file);
    }
    metas
}

pub fn theme_links() -> Vec<String> {
    string_list(THEME_LINKS_KEY)
}

pub fn add_theme_link(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if !url.starts_with("https://") {
        return Err("Theme link must start with https://".to_owned());
    }
    let mut links = theme_links();
    if !links.iter().any(|l| l == url) {
        links.push(url.to_owned());
        settings_model::put(
            THEME_LINKS_KEY,
            Value::Array(links.into_iter().map(Value::String).collect()),
        );
        if ONLINE_SYNC_RUNNING.load(Ordering::Acquire) {
            ONLINE_SYNC_PENDING.store(true, Ordering::SeqCst);
        }
        bump_theme_revision();
    }
    Ok(url.to_owned())
}

pub fn remove_theme_link(url: &str) {
    let mut links = theme_links();
    links.retain(|l| l != url);
    settings_model::put(
        THEME_LINKS_KEY,
        Value::Array(links.into_iter().map(Value::String).collect()),
    );
    set_theme_enabled(url, false);
    set_activation_mode(url, "always");
    if let Ok(mut cache) = ONLINE_CACHE.write() {
        cache.remove(link_url(url));
    }
    bump_theme_revision();
}

pub fn cached_online_theme(link: &str) -> Option<String> {
    let url = link_url(link);
    if let Ok(cache) = ONLINE_CACHE.read()
        && let Some(css) = cache.get(url)
    {
        return Some(css.clone());
    }
    let path = url_cache_file(url);
    let css = fs::read_to_string(path).ok()?;
    if let Ok(mut cache) = ONLINE_CACHE.write() {
        cache.insert(url.to_owned(), css.clone());
    }
    Some(css)
}

fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{pid}.{seq}"));
    let tmp = PathBuf::from(tmp_os);
    fs::write(&tmp, contents)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn synced_urls() -> BTreeSet<String> {
    let mut urls: BTreeSet<String> = theme_links()
        .iter()
        .chain(&string_list(ENABLED_THEME_LINKS_KEY))
        .map(|link| link_url(link).to_owned())
        .collect();
    let mut sheets: Vec<String> = urls.iter().filter_map(|url| cached_online_theme(url)).collect();
    sheets.extend(
        string_list(ENABLED_THEMES_KEY)
            .iter()
            .filter_map(|file| read_theme(file).ok()),
    );
    if settings_model::get("useQuickCss") {
        sheets.push(get_quick_css());
    }
    while let Some(css) = sheets.pop() {
        for url in imports(&css) {
            if urls.len() < MAX_SYNCED_URLS && urls.insert(url.clone()) {
                sheets.extend(cached_online_theme(&url));
            }
        }
    }
    urls
}

/// Download all configured HTTPS theme links in a background thread and cache them on disk.
pub fn sync_online_themes_async() {
    if synced_urls().is_empty() {
        return;
    }
    ONLINE_SYNC_PENDING.store(true, Ordering::SeqCst);
    if ONLINE_SYNC_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                ONLINE_SYNC_RUNNING.store(false, Ordering::SeqCst);
            }
        }
        let mut guard = Some(ResetGuard);
        let _ = fs::create_dir_all(online_cache_dir());
        let mut fetched = BTreeSet::new();
        loop {
            if ONLINE_SYNC_PENDING.swap(false, Ordering::SeqCst) {
                fetched.clear();
            }
            for url in synced_urls() {
                if !url.starts_with("https://") || !fetched.insert(url.clone()) {
                    continue;
                }
                if let Some(bytes) = crate::api::rest::download_https(&url)
                    && bytes.len() <= MAX_CSS_BYTES
                    && let Ok(css) = String::from_utf8(bytes)
                {
                    if !synced_urls().contains(&url) {
                        continue;
                    }
                    let _ = write_atomic(&url_cache_file(&url), &css);
                    if !synced_urls().contains(&url) {
                        continue;
                    }
                    for link in theme_links().iter().filter(|link| link_url(link) == url) {
                        if activation_mode(link) == "always"
                            && let Some(mode) = declared_mode(&css)
                        {
                            set_activation_mode(link, mode);
                        }
                    }
                    if let Ok(mut cache) = ONLINE_CACHE.write() {
                        cache.insert(url, css);
                    }
                    themes_changed();
                }
            }
            // A sheet that just arrived may import more.
            if ONLINE_SYNC_PENDING.load(Ordering::SeqCst) || !synced_urls().is_subset(&fetched) {
                continue;
            }
            drop(guard.take());
            if ONLINE_SYNC_PENDING.load(Ordering::SeqCst) && !ONLINE_SYNC_RUNNING.swap(true, Ordering::SeqCst) {
                guard = Some(ResetGuard);
                continue;
            }
            break;
        }
    });
}

/// Enabled plugin styles, online themes, local themes, then QuickCSS, so later ones win.
pub fn active_css(is_light: bool) -> String {
    let applies = |theme: &str| match activation_mode(theme) {
        "light" => is_light,
        "dark" => !is_light,
        _ => true,
    };
    let mut combined = String::new();
    if let Ok(list) = PLUGIN_STYLES.read() {
        for s in list.iter().filter(|s| s.enabled) {
            combined.push_str(&s.css);
            combined.push('\n');
        }
    }
    let mut seen = BTreeSet::new();
    for link in string_list(ENABLED_THEME_LINKS_KEY) {
        if applies(&link)
            && seen.insert(link_url(&link).to_owned())
            && let Some(css) = cached_online_theme(&link)
        {
            push_sheet(&mut combined, &options::apply(&link, css), &mut seen);
        }
    }
    for file in string_list(ENABLED_THEMES_KEY) {
        if applies(&file)
            && let Ok(css) = read_theme(&file)
        {
            push_sheet(&mut combined, &options::apply(&file, css), &mut seen);
        }
    }
    if settings_model::get("useQuickCss") {
        let q = get_quick_css();
        if !q.is_empty() {
            push_sheet(&mut combined, &q, &mut seen);
        }
    }
    combined
}

fn selector_matches_mode(selector_list: &str, is_light: bool) -> bool {
    let trimmed = selector_list.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("@media") {
        let wants_light = lower.contains("prefers-color-scheme") && lower.contains("light");
        let wants_dark = lower.contains("prefers-color-scheme") && lower.contains("dark");
        return match (wants_light, wants_dark) {
            (true, false) => is_light,
            (false, true) => !is_light,
            _ => true,
        };
    }
    // Check comma-separated selectors: block applies if ANY selector matches the active mode.
    for part in lower.split(',') {
        let part = part.trim();
        let has_light = part.contains(".theme-light");
        let has_dark = part.contains(".theme-dark")
            || part.contains(".theme-darker")
            || part.contains(".theme-midnight")
            || part.contains(".theme-onyx")
            || part.contains(".theme-ash");
        let matches = match (has_light, has_dark) {
            (true, false) => is_light,
            (false, true) => !is_light,
            _ => true,
        };
        if matches {
            return true;
        }
    }
    false
}

/// Extract `--custom-property: value;` declarations from CSS (skipping block comments)
/// while respecting `.theme-dark` / `.theme-light` and `@media (prefers-color-scheme: ...)` blocks.
pub fn parse_css_variables_for_mode(css: &str, is_light: bool) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let cleaned = strip_comments(css);

    // Whether each open block applies, and whether it styles the page itself.
    let mut stack: Vec<(bool, bool)> = Vec::new();
    let mut buf = String::new();
    let mut in_quote: Option<char> = None;
    let mut escaped = false;

    let flush_decl = |raw: &str, (active, page): (bool, bool), vars: &mut BTreeMap<String, String>| {
        if !active {
            return;
        }
        let decl = raw.trim();
        let Some((name, val)) = decl.split_once(':') else {
            return;
        };
        let mut name = name.trim();
        let val = strip_important(val);
        if page && matches!(name, "background" | "background-image") && val.contains("url(") {
            name = "background-image";
        } else if !name.starts_with("--") {
            return;
        }
        if !name.is_empty() && !val.is_empty() {
            vars.insert(name.to_owned(), val.to_owned());
        }
    };

    for ch in cleaned.chars() {
        if let Some(q) = in_quote {
            buf.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quote = Some(ch);
                buf.push(ch);
            }
            '{' => {
                let parent_active = stack.last().is_none_or(|&(active, _)| active);
                let active = parent_active && selector_matches_mode(&buf, is_light);
                stack.push((active, styles_the_page(&buf)));
                buf.clear();
            }
            '}' => {
                let block = stack.last().copied().unwrap_or((true, false));
                flush_decl(&buf, block, &mut vars);
                buf.clear();
                stack.pop();
            }
            ';' => {
                let block = stack.last().copied().unwrap_or((true, false));
                flush_decl(&buf, block, &mut vars);
                buf.clear();
            }
            _ => buf.push(ch),
        }
    }
    let block = stack.last().copied().unwrap_or((true, false));
    flush_decl(&buf, block, &mut vars);
    vars
}

fn styles_the_page(selectors: &str) -> bool {
    selectors
        .split(',')
        .map(str::trim)
        .any(|s| matches!(s, "body" | "html" | ":root" | "#app-mount") || s.starts_with(".theme-") && !s.contains(' '))
}

fn rgb_to_hsla(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if (max - min).abs() < 1e-6 {
        return [0.0, 0.0, l, a];
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    [h, s, l, a]
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s <= 1e-6 {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0)]
}

const MAX_RESOLVED_VAR_LEN: usize = 64 << 10;
const MAX_RESOLVED_VAR_STEPS: usize = 256;

fn strip_important(mut val: &str) -> &str {
    loop {
        let trimmed = val.trim();
        if let Some(prefix_len) = trimmed.len().checked_sub(10)
            && trimmed.is_char_boundary(prefix_len)
            && trimmed[prefix_len..].eq_ignore_ascii_case("!important")
        {
            val = &trimmed[..prefix_len];
            continue;
        }
        return trimmed;
    }
}

fn push_capped(out: &mut String, s: &str) -> bool {
    let rem = MAX_RESOLVED_VAR_LEN.saturating_sub(out.len());
    if rem == 0 {
        return false;
    }
    if s.len() <= rem {
        out.push_str(s);
        true
    } else {
        let mut end = rem;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&s[..end]);
        false
    }
}

fn resolve_css_vars_into(vars: &BTreeMap<String, String>, raw: &str, depth: u8, steps: &mut usize, out: &mut String) {
    if *steps >= MAX_RESOLVED_VAR_STEPS || out.len() >= MAX_RESOLVED_VAR_LEN {
        return;
    }
    *steps += 1;
    let raw = strip_important(raw);
    if depth == 0 || !raw.contains("var(") {
        let _ = push_capped(out, raw);
        return;
    }
    let mut rest = raw;
    while let Some(idx) = rest.find("var(") {
        if *steps >= MAX_RESOLVED_VAR_STEPS || !push_capped(out, &rest[..idx]) {
            return;
        }
        let after = &rest[idx + 4..];
        let mut parens = 1usize;
        let mut end = None;
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => parens += 1,
                ')' => {
                    parens -= 1;
                    if parens == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end_idx) = end else {
            let _ = push_capped(out, &rest[idx..]);
            return;
        };
        let inside = after[..end_idx].trim();
        let (var_name, fallback) = match inside.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inside, None),
        };
        if let Some(target) = vars.get(var_name) {
            resolve_css_vars_into(vars, target, depth - 1, steps, out);
        } else if let Some(fb) = fallback {
            resolve_css_vars_into(vars, fb, depth - 1, steps, out);
        } else {
            *steps += 1;
        }
        if *steps >= MAX_RESOLVED_VAR_STEPS || out.len() >= MAX_RESOLVED_VAR_LEN {
            return;
        }
        rest = &after[end_idx + 1..];
    }
    let _ = push_capped(out, rest);
}

pub(crate) fn resolve_css_vars(vars: &BTreeMap<String, String>, raw: &str, depth: u8) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_RESOLVED_VAR_LEN));
    let mut steps = 0usize;
    resolve_css_vars_into(vars, raw, depth, &mut steps, &mut out);
    out
}

fn parse_css_alpha(raw: &str) -> Option<f32> {
    if let Some(pct) = raw.strip_suffix('%') {
        pct.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| (v / 100.0).clamp(0.0, 1.0))
    } else {
        raw.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
    }
}

/// Parse `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)` into `(HSLA, RGB)`.
pub fn parse_css_color(raw: &str) -> Option<([f32; 4], [f32; 3])> {
    parse_color(strip_important(raw), 0)
}

fn parse_color(s: &str, depth: u8) -> Option<([f32; 4], [f32; 3])> {
    if depth > 8 {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        let (r, g, b, a) = match hex.len() {
            3 => {
                let d = |i| {
                    u8::from_str_radix(&hex[i..i + 1], 16)
                        .ok()
                        .map(|v| (v * 17) as f32 / 255.0)
                };
                (d(0)?, d(1)?, d(2)?, 1.0)
            }
            4 => {
                let d = |i| {
                    u8::from_str_radix(&hex[i..i + 1], 16)
                        .ok()
                        .map(|v| (v * 17) as f32 / 255.0)
                };
                (d(0)?, d(1)?, d(2)?, d(3)?)
            }
            6 => {
                let d = |i| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| v as f32 / 255.0);
                (d(0)?, d(2)?, d(4)?, 1.0)
            }
            8 => {
                let d = |i| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| v as f32 / 255.0);
                (d(0)?, d(2)?, d(4)?, d(6)?)
            }
            _ => return None,
        };
        return Some((rgb_to_hsla(r, g, b, a), [r, g, b]));
    }
    let lower = s.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(([0.0; 4], [0.0; 3]));
    }
    if let Ok((r, g, b)) = cssparser::color::parse_named_color(&lower) {
        let [r, g, b] = [r, g, b].map(|c| f32::from(c) / 255.0);
        return Some((rgb_to_hsla(r, g, b, 1.0), [r, g, b]));
    }
    if let Some(inner) = lower.strip_prefix("oklch(").and_then(|s| s.strip_suffix(')')) {
        let (channels, alpha) = match inner.split_once('/') {
            Some((v, a)) => (v, parse_css_alpha(a.trim())?),
            None => (inner, 1.0),
        };
        let mut words = channels.split_whitespace();
        let channel = |s: &str, scale: f32| -> Option<f32> {
            let v = if let Some(p) = s.strip_suffix('%') {
                p.parse::<f32>().ok()? * scale / 100.0
            } else {
                s.parse().ok()?
            };
            v.is_finite().then_some(v)
        };
        let l = channel(words.next()?, 1.0)?.clamp(0., 1.);
        let c = channel(words.next()?, 0.4)?.max(0.);
        let h = words.next()?;
        let angle = if let Some(t) = h.strip_suffix("turn") {
            t.parse::<f32>().ok()? * std::f32::consts::TAU
        } else if let Some(t) = h.strip_suffix("rad") {
            t.parse().ok()?
        } else {
            h.strip_suffix("deg").unwrap_or(h).parse::<f32>().ok()?.to_radians()
        };
        if words.next().is_some() || !angle.is_finite() {
            return None;
        }
        let (a, b) = (c * angle.cos(), c * angle.sin());
        let x = (l + 0.39633778 * a + 0.21580376 * b).powi(3);
        let y = (l - 0.105561346 * a - 0.06385417 * b).powi(3);
        let z = (l - 0.08948418 * a - 1.2914855 * b).powi(3);
        let rgb = [
            4.0767417 * x - 3.3077116 * y + 0.23096994 * z,
            -1.268438 * x + 2.6097574 * y - 0.34131938 * z,
            -0.0041960863 * x - 0.7034186 * y + 1.7076147 * z,
        ];
        if !rgb.iter().all(|v| v.is_finite()) {
            return None;
        }
        let [r, g, b] = rgb.map(|v| {
            if v < 0.0031308 {
                12.92 * v.max(0.)
            } else {
                1.055 * v.min(1.).powf(1. / 2.4) - 0.055
            }
        });
        return Some((rgb_to_hsla(r, g, b, alpha), [r, g, b]));
    }
    if let Some(inner) = lower.strip_prefix("color-mix(").and_then(|s| s.strip_suffix(')')) {
        let (mode, colors) = inner.split_once(',')?;
        let mut level = 0usize;
        let mut split = None;
        for (i, ch) in colors.char_indices() {
            match ch {
                '(' => level += 1,
                ')' => level = level.checked_sub(1)?,
                ',' if level == 0 && split.replace(i).is_some() => return None,
                _ => {}
            }
        }
        if level != 0 {
            return None;
        }
        let at = split?;
        let operand = |s: &str| {
            let s = s.trim();
            let (color, weight) = if let Some(w) = s.strip_suffix('%') {
                let (color, p) = w.rsplit_once(char::is_whitespace)?;
                let p = p.parse::<f32>().ok()? / 100.;
                if !(0.0..=1.0).contains(&p) {
                    return None;
                }
                (color.trim(), Some(p))
            } else {
                (s, None)
            };
            Some((parse_color(color, depth + 1)?, weight))
        };
        let ((mut a, rgb_a), wa) = operand(&colors[..at])?;
        let ((mut b, rgb_b), wb) = operand(&colors[at + 1..])?;
        let left = wa.unwrap_or(1. - wb.unwrap_or(0.5));
        let right = wb.unwrap_or(1. - left);
        let sum = left + right;
        if sum == 0. {
            return None;
        }
        let total = a[3] * left + b[3] * right;
        let alpha = total / sum.max(1.);
        let t = if total == 0. { right / sum } else { b[3] * right / total };
        let mix = |x: f32, y: f32| x + (y - x) * t;
        match mode.trim() {
            "in srgb" => {
                let [r, g, b] = std::array::from_fn(|i| mix(rgb_a[i], rgb_b[i]));
                return Some((rgb_to_hsla(r, g, b, alpha), [r, g, b]));
            }
            "in hsl" => {
                if a[1] == 0. {
                    a[0] = b[0];
                }
                if b[1] == 0. {
                    b[0] = a[0];
                }
                let delta = b[0] - a[0];
                let h =
                    (a[0] + (delta - if delta.abs() > 0.5 { delta.signum() } else { 0. }) * right / sum).rem_euclid(1.);
                let (s, l) = (mix(a[1], b[1]), mix(a[2], b[2]));
                return Some(([h, s, l, alpha], hsl_to_rgb(h, s, l)));
            }
            _ => return None,
        }
    }
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split([',', '/', ' ']).filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3 {
            let r = parts[0]
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .clamp(0.0, 255.0)
                / 255.0;
            let g = parts[1]
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .clamp(0.0, 255.0)
                / 255.0;
            let b = parts[2]
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .clamp(0.0, 255.0)
                / 255.0;
            let a = match parts.get(3) {
                Some(v) => parse_css_alpha(v)?,
                None => 1.0,
            };
            return Some((rgb_to_hsla(r, g, b, a), [r, g, b]));
        }
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split([',', '/', ' ']).filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3 {
            let h = parts[0]
                .trim_end_matches("deg")
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .rem_euclid(360.0)
                / 360.0;
            let sat = parts[1]
                .trim_end_matches('%')
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .clamp(0.0, 100.0)
                / 100.0;
            let lig = parts[2]
                .trim_end_matches('%')
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())?
                .clamp(0.0, 100.0)
                / 100.0;
            let a = match parts.get(3) {
                Some(v) => parse_css_alpha(v)?,
                None => 1.0,
            };
            return Some(([h, sat, lig, a], hsl_to_rgb(h, sat, lig)));
        }
    }
    None
}

#[cfg(any(test, target_os = "macos"))]
pub fn active_palette() -> ThemePalette {
    active_palette_for_mode(host_light_mode())
}

pub fn active_palette_for_mode(is_light: bool) -> ThemePalette {
    let css = active_css(is_light);
    if css.is_empty() {
        return ThemePalette::default();
    }
    let vars = parse_css_variables_for_mode(&css, is_light);
    palette_from_vars(vars)
}

pub(crate) fn palette_from_vars(vars: BTreeMap<String, String>) -> ThemePalette {
    let pick = |keys: &[&str]| -> Option<([f32; 4], [f32; 3])> {
        for &k in keys {
            if let Some(val) = vars.get(k) {
                let resolved = resolve_css_vars(&vars, val, 8);
                if let Some(parsed) = parse_css_color(&resolved) {
                    return Some(parsed);
                }
            }
        }
        None
    };
    // Support ClientTheme's `--theme-h` / `--theme-s` / `--theme-l` custom variables when
    // explicit `--background-*` tokens are not provided.
    let client_theme_hsl = || -> Option<([f32; 4], [f32; 3])> {
        let h_raw = vars.get("--theme-h")?;
        let s_raw = vars.get("--theme-s")?;
        let l_raw = vars.get("--theme-l")?;
        let h = resolve_css_vars(&vars, h_raw, 4)
            .trim()
            .trim_end_matches("deg")
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?
            .rem_euclid(360.0)
            / 360.0;
        let s = resolve_css_vars(&vars, s_raw, 4)
            .trim()
            .trim_end_matches('%')
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?
            .clamp(0.0, 100.0)
            / 100.0;
        let l = resolve_css_vars(&vars, l_raw, 4)
            .trim()
            .trim_end_matches('%')
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?
            .clamp(0.0, 100.0)
            / 100.0;
        Some(([h, s, l, 1.0], hsl_to_rgb(h, s, l)))
    };
    let ct_base = client_theme_hsl();
    let bg_primary = pick(&[
        "--background-primary",
        "--bg-base-primary",
        "--background-base-lower",
        "--bg-overlay-chat",
    ])
    .or(ct_base);
    let bg_secondary = pick(&[
        "--background-secondary",
        "--background-secondary-alt",
        "--bg-base-secondary",
        "--background-base-low",
        "--background-tertiary",
        "--bg-base-tertiary",
    ])
    .or_else(|| {
        ct_base.map(|([h, s, l, a], _)| {
            let l2 = (l * 0.85).clamp(0.0, 1.0);
            ([h, s, l2, a], hsl_to_rgb(h, s, l2))
        })
    });
    let bg_tertiary = pick(&[
        "--background-tertiary",
        "--bg-base-tertiary",
        "--background-base-lowest",
    ]);
    let surface_card = pick(&[
        "--background-floating",
        "--background-surface-high",
        "--background-surface-higher",
        "--card-primary-bg",
        "--modal-background",
    ]);
    let border = pick(&[
        "--background-modifier-accent",
        "--border-subtle",
        "--border-normal",
        "--border-faint",
        "--border-strong",
    ]);
    let accent = pick(&[
        "--brand-500",
        "--brand-experiment",
        "--accent-color",
        "--control-brand-foreground",
    ])
    .or_else(|| {
        ct_base.map(|([h, s, _l, a], _)| {
            let s2 = (s * 1.2).clamp(0.35, 0.95);
            let l2 = 0.62;
            ([h, s2, l2, a], hsl_to_rgb(h, s2, l2))
        })
    });
    let header = pick(&["--header-primary", "--text-strong", "--interactive-active"]);
    let text = pick(&["--text-normal", "--text-primary", "--text-default", "--header-primary"]);
    let muted = pick(&[
        "--text-muted",
        "--text-secondary",
        "--channels-default",
        "--header-secondary",
        "--interactive-muted",
    ]);
    let window_bg = bg_tertiary.or(bg_primary).or(bg_secondary);
    let tokens = vars
        .iter()
        .filter_map(|(name, value)| {
            let ([.., alpha], [r, g, b]) = parse_css_color(&resolve_css_vars(&vars, value, 8))?;
            let [r, g, b, a] = [r, g, b, alpha].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
            Some((name.strip_prefix("--")?.to_owned(), u32::from_be_bytes([r, g, b, a])))
        })
        .collect();
    let font = |name: &str| {
        const STOCK: [&str; 11] = [
            "gg sans",
            "gg mono",
            "gg sans mono",
            "ggsans",
            "serif",
            "sans-serif",
            "monospace",
            "system-ui",
            "inherit",
            "initial",
            "unset",
        ];
        let value = resolve_css_vars(&vars, vars.get(name)?, 8);
        let first = value
            .split(',')
            .map(|family| strip_important(family).trim_matches(['"', '\'', ' ']))
            .find(|family| !family.is_empty())?;
        if STOCK.iter().any(|stock| first.eq_ignore_ascii_case(stock)) {
            return None;
        }
        // Google Fonts is case sensitive and themes often write the name in lowercase.
        if first.chars().any(char::is_uppercase) {
            return Some(first.to_owned());
        }
        let words = first.split(' ').map(|word| {
            let mut letters = word.chars();
            let initial = letters.next().map(|c| c.to_ascii_uppercase());
            initial.into_iter().chain(letters).collect::<String>()
        });
        Some(words.collect::<Vec<_>>().join(" "))
    };
    // There is no Discord variable for this, these are the names popular themes use.
    let switched_off = vars
        .get("--background-image")
        .is_some_and(|value| value.trim() == "off");
    let background_image = [
        "--background-image-url",
        "--background-image",
        "--app-bg",
        "background-image",
    ]
    .iter()
    .filter(|_| !switched_off)
    .find_map(|name| {
        let value = resolve_css_vars(&vars, vars.get(*name)?, 8);
        value
            .find("url(")
            .and_then(|at| css_url(&value[at..]))
            .map(str::to_owned)
    });
    ThemePalette {
        font_ui: font("--font-primary"),
        font_code: font("--font-code"),
        background_image,
        bg_rgb: window_bg.map(|(_, rgb)| rgb),
        bg_primary_rgb: bg_primary.map(|(_, rgb)| rgb),
        bg_secondary_rgb: bg_secondary.map(|(_, rgb)| rgb),
        bg_tertiary_rgb: bg_tertiary.map(|(_, rgb)| rgb),
        surface_rgb: surface_card.map(|(_, rgb)| rgb),
        border_rgb: border.map(|(_, rgb)| rgb),
        header_rgb: header.map(|(_, rgb)| rgb),
        accent_rgb: accent.map(|(_, rgb)| rgb),
        text_rgb: text.map(|(_, rgb)| rgb),
        muted_rgb: muted.map(|(_, rgb)| rgb),
        tokens,
    }
}

pub fn reload_themes() {
    options::reload_icons();
    themes_changed();
}

static WATCHER_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn file_stamp(path: &std::path::Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some((meta.len(), mtime))
}

#[allow(clippy::type_complexity)]
fn styles_disk_fingerprint() -> (Option<(u64, u128)>, Vec<(String, u64, u128)>) {
    let qcss = file_stamp(&quick_css_file_path());
    let mut themes = Vec::new();
    if let Ok(entries) = fs::read_dir(themes_dir_path()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("css")
                && let (Some(name), Some((len, mtime))) = (
                    path.file_name().and_then(|n| n.to_str()).map(str::to_owned),
                    file_stamp(&path),
                )
            {
                themes.push((name, len, mtime));
            }
        }
    }
    themes.sort();
    (qcss, themes)
}

/// Watch `quickCss.css` and `themes/*.css` in a lightweight background thread
/// so external editor edits live-reload `ManaTheme` and the Themes UI automatically.
pub fn start_watcher() {
    ensure_settings_listener();
    if WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(error) = prepare_themes_folder() {
            crate::log(&format!("themes: preparing the themes folder failed: {error}"));
        }
        let mut last = styles_disk_fingerprint();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            crate::plugin_api::surface_classes::refresh_stylesheets(theme_revision());
            let next = styles_disk_fingerprint();
            if next != last {
                last = next;
                reload_themes();
                sync_online_themes_async();
            }
        }
    });
}

// Phoenix reads the theme again only when a view renders.
fn plugin_styles_changed() {
    bump_theme_revision();
    crate::plugin_api::surface_classes::redraw();
}

pub fn register_style(owner: &str, id: &str, css: &str) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("style id is required".to_owned());
    }
    if css.len() > MAX_CSS_BYTES {
        return Err("stylesheet exceeds size limit".to_owned());
    }
    let mut list = PLUGIN_STYLES.write().unwrap_or_else(|e| e.into_inner());
    list.retain(|s| !(s.owner == owner && s.id == id));
    list.push(PluginStyle {
        owner: owner.to_owned(),
        id: id.to_owned(),
        css: css.to_owned(),
        enabled: true,
    });
    drop(list);
    plugin_styles_changed();
    Ok(())
}

pub fn set_style_enabled(owner: &str, id: &str, enabled: bool) -> bool {
    let mut list = PLUGIN_STYLES.write().unwrap_or_else(|e| e.into_inner());
    if let Some(style) = list.iter_mut().find(|s| s.owner == owner && s.id == id) {
        style.enabled = enabled;
        drop(list);
        plugin_styles_changed();
        true
    } else {
        false
    }
}

pub fn unregister_style(owner: &str, id: &str) -> bool {
    let mut list = PLUGIN_STYLES.write().unwrap_or_else(|e| e.into_inner());
    let before = list.len();
    list.retain(|s| !(s.owner == owner && s.id == id));
    let changed = list.len() != before;
    drop(list);
    if changed {
        plugin_styles_changed();
    }
    changed
}

pub fn clear_owner(owner: &str) {
    let mut list = PLUGIN_STYLES.write().unwrap_or_else(|e| e.into_inner());
    let before = list.len();
    list.retain(|s| s.owner != owner);
    let changed = list.len() != before;
    drop(list);
    if changed {
        plugin_styles_changed();
    }
}

pub fn list_styles() -> Value {
    let list = PLUGIN_STYLES.read().unwrap_or_else(|e| e.into_inner());
    Value::Array(
        list.iter()
            .map(|s| {
                json!({
                    "owner": s.owner,
                    "id": s.id,
                    "css": s.css,
                    "enabled": s.enabled,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_css_themes_and_plugin_styles_round_trip() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("eq-styles-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &tmp) };

        set_quick_css("/* test */\n:root { --brand-500: #cba6f7; }").unwrap();
        assert_eq!(get_quick_css(), "/* test */\n:root { --brand-500: #cba6f7; }");

        let custom = "sample.theme.css";
        write_theme(
            custom,
            "/**\n * @param fade number 0.5 0..1 Fade\n */\n#x { opacity:var(--param-fade, 0); content: \"var(--param-fade)\" }",
        )
        .unwrap();
        set_theme_enabled(custom, true);
        assert!(active_css(false).contains("opacity:0.5"));
        assert!(options::change(&json!({"file":custom,"key":"fade","value":"2"})).is_none());
        options::change(&json!({"file":custom,"key":"fade","value":"0.7"})).unwrap();
        assert!(active_css(false).contains(r#"opacity:0.7; content: "var(--param-fade)""#));
        delete_theme(custom).unwrap();

        let preset_file = "catppuccin-mocha.theme.css";
        set_theme_enabled(preset_file, true);
        assert!(is_theme_enabled(preset_file));
        let midnight = "midnight.theme.css";
        write_theme(midnight, "/**\n * @name Custom Midnight\n */").unwrap();
        let metas = list_theme_metas();
        assert!(
            metas
                .iter()
                .any(|meta| meta.file == midnight && meta.name == "Custom Midnight")
        );
        assert_eq!(metas.len(), PRESETS.len());
        let meta = metas.iter().find(|meta| meta.file == preset_file).unwrap();
        assert_eq!(meta.name, "Catppuccin Mocha");
        assert_eq!(meta.author, "Catppuccin");
        assert!(meta.enabled);
        assert_eq!(list_themes().len(), PRESETS.len());
        assert!(themes_dir_path().join(preset_file).is_file());

        let pal = active_palette();
        assert!(pal.bg_secondary_rgb.is_some());
        assert!(pal.accent_rgb.is_some());
        assert!(pal.bg_rgb.is_some());
        assert!(active_css(false).contains("--background-primary: #1e1e2e"));

        let url = "https://example.com/theme.css";
        assert!(add_theme_link("http://insecure.example/a.css").is_err());
        add_theme_link(url).unwrap();
        ONLINE_CACHE
            .write()
            .unwrap()
            .insert(url.to_owned(), ":root { --online: 1; }".to_owned());
        assert_eq!(theme_links(), vec![url]);
        assert!(!active_css(false).contains("--online"));

        assert!(write_theme("../escape", "bad").is_err());
        write_theme("local", ":root { --local: 1; }").unwrap();
        let local = "local.theme.css";
        set_theme_enabled(local, true);
        set_theme_enabled(url, true);
        set_quick_css(":root { --quick: 1; }").unwrap();
        settings_model::set("useQuickCss", true);
        register_style("StyleTest", "order", ":root { --plugin: 1; }").unwrap();
        assert_eq!(list_theme_metas().iter().filter(|meta| meta.enabled).count(), 3);
        assert_eq!(
            settings_model::value(ENABLED_THEMES_KEY),
            Some(json!([preset_file, local]))
        );
        assert_eq!(settings_model::value(ENABLED_THEME_LINKS_KEY), Some(json!([url])));
        let css = active_css(false);
        let at = |needle: &str| css.find(needle).unwrap();
        assert!(at("--plugin") < at("--online"));
        assert!(at("--online") < at("--background-primary"));
        assert!(at("--background-primary") < at("--local"));
        assert!(at("--local") < at("--quick"));
        clear_owner("StyleTest");

        let prefixed = format!("@light {url}");
        settings_model::put(ENABLED_THEME_LINKS_KEY, json!([prefixed]));
        assert!(active_css(false).contains("--online"));
        settings_model::put(
            ACTIVATION_MODES_KEY,
            json!({ prefixed.as_str(): "light", local: "dark" }),
        );
        assert!(active_css(true).contains("--online"));
        assert!(!active_css(true).contains("--local"));
        assert!(!active_css(false).contains("--online"));
        assert!(active_css(false).contains("--local"));

        set_activation_mode(local, "always");
        assert_eq!(activation_mode(local), "always");
        set_activation_mode(local, "dark");

        let imported = "https://example.com/imported.css";
        ONLINE_CACHE
            .write()
            .unwrap()
            .insert(imported.to_owned(), ":root { --imported: 1; }".to_owned());
        write_theme(
            "local",
            &format!(
                "/* @import url(https://example.com/off.css); */\n@import url('{imported}');\n:root {{ --local: 1; }}"
            ),
        )
        .unwrap();
        let css = active_css(false);
        assert!(css.find("--imported").unwrap() < css.find("--local").unwrap());
        assert!(synced_urls().contains(imported));
        assert!(!synced_urls().contains("https://example.com/off.css"));
        assert_eq!(declared_mode("/* a */\n@light;\n.x {}"), Some("light"));
        assert_eq!(declared_mode("@lightbox {}"), None);

        set_theme_enabled(url, true);
        remove_theme_link(url);
        assert!(theme_links().is_empty());
        assert!(!is_theme_enabled(url));
        delete_theme(local).unwrap();
        assert_eq!(
            settings_model::value(ACTIVATION_MODES_KEY),
            Some(json!({ prefixed.as_str(): "light" }))
        );
        delete_theme(preset_file).unwrap();
        let before_reload = theme_revision();
        reload_themes();
        assert!(theme_revision() > before_reload);
        assert!(!is_theme_enabled(preset_file));
        assert!(!active_css(false).contains("--background-primary"));
        assert_eq!(list_theme_metas().len(), PRESETS.len() - 1);
        assert!(!themes_dir_path().join(preset_file).exists());

        assert!(parse_css_color("#fff").is_some());
        assert!(parse_css_color("rgba(88, 101, 242, 0.9)").is_some());
        let (_, hsl_rgb) = parse_css_color("hsl(240, 100%, 50%)").unwrap();
        assert!(hsl_rgb[0] < 0.01 && hsl_rgb[1] < 0.01 && hsl_rgb[2] > 0.99);
        assert!(parse_css_color("hsl(235, 86%, 65%)").is_some());

        register_style("StyleTest", "main", ".x { display: none; }").unwrap();
        assert!(set_style_enabled("StyleTest", "main", false));
        assert!(
            list_styles()
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == "main" && s["enabled"] == false)
        );
        clear_owner("StyleTest");
        assert!(
            list_styles()
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["owner"] != "StyleTest")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn theme_fonts_and_background_image_are_read() {
        let read = |css: &str| palette_from_vars(parse_css_variables_for_mode(css, false));
        let pal = read(
            "body { --font: 'open sans'; --code-font: ''; --background-image: url(\"https://a.test/a.jpg\");
                    --font-primary: var(--font), 'gg sans'; --font-code: var(--code-font), 'gg mono', Consolas; }",
        );
        assert_eq!(pal.font_ui.as_deref(), Some("Open Sans"));
        assert_eq!(pal.font_code, None);
        assert_eq!(pal.background_image.as_deref(), Some("https://a.test/a.jpg"));
        let pal = read(":root { --font-primary: \"gg sans\", Poppins; --app-bg: url(https://a.test/b.png) }");
        assert_eq!(pal.font_ui, None);
        assert_eq!(pal.background_image.as_deref(), Some("https://a.test/b.png"));
        let off = "body { --background-image: off; --background-image-url: url('https://a.test/c.png'); }";
        assert_eq!(read(off).background_image, None);
        let rule =
            ".theme-dark { background: url(https://a.test/d.png) center } .x { background: url(https://a.test/e.png) }";
        assert_eq!(read(rule).background_image.as_deref(), Some("https://a.test/d.png"));
        assert_eq!(
            read(".x { background-image: url(https://a.test/e.png) }").background_image,
            None
        );
    }

    #[test]
    fn theme_dark_and_light_selectors_do_not_clobber_each_other() {
        let css = r#"
            :root {
                --brand-500: #cba6f7;
                --border-subtle: #45475a;
            }
            .theme-dark {
                --background-primary: #1e1e2e;
                --background-floating: #181825;
                --text-normal: #cdd6f4;
            }
            .theme-light {
                --background-primary: #eff1f5;
                --background-floating: #e6e9ef;
                --text-normal: #4c4f69;
            }
        "#;
        let dark_vars = parse_css_variables_for_mode(css, false);
        assert_eq!(
            dark_vars.get("--background-primary").map(String::as_str),
            Some("#1e1e2e")
        );
        assert_eq!(dark_vars.get("--text-normal").map(String::as_str), Some("#cdd6f4"));
        assert_eq!(dark_vars.get("--brand-500").map(String::as_str), Some("#cba6f7"));

        let light_vars = parse_css_variables_for_mode(css, true);
        assert_eq!(
            light_vars.get("--background-primary").map(String::as_str),
            Some("#eff1f5")
        );
        assert_eq!(light_vars.get("--text-normal").map(String::as_str), Some("#4c4f69"));
        assert_eq!(light_vars.get("--brand-500").map(String::as_str), Some("#cba6f7"));

        let pal = palette_from_vars(dark_vars);
        assert!(pal.surface_rgb.is_some());
        assert!(pal.border_rgb.is_some());
    }
}

#[test]
fn theme_colors_mix_nested_colors_and_preserve_alpha() {
    let (_, red) = parse_css_color("oklch(62.7955% 0.257683 29.2339)").unwrap();
    assert!(red[0] > 0.999 && red[1] < 0.001 && red[2] < 0.001);
    assert_eq!(parse_css_color("rebeccapurple"), parse_css_color("#663399"));
    let (hsla, rgb) = parse_css_color("color-mix(in srgb, color-mix(in hsl, red, blue), transparent 25%)").unwrap();
    assert_eq!(hsla[3], 0.75);
    assert!(rgb[0] > 0.999 && rgb[1] < 0.001 && rgb[2] > 0.999);
    for bad in [
        "color-mix(in hsl, red 0%, blue 0%)",
        "oklch(1 NaN 0)",
        "color-mix(in xyz, red, blue)",
    ] {
        assert!(parse_css_color(bad).is_none());
    }
}
