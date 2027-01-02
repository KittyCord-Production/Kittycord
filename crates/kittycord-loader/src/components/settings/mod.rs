// Native Equicord settings section, prepended to the sidebar's section table.

pub mod tabs;

use core::arch::global_asm;
use core::fmt;
use core::mem::transmute;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;

use crate::components::gpui;
use crate::utils::arguments;
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::sys;

// id-hash: a map key, exact hash algorithm unknown; a distinct value works live.
const EQ_ID_HASH: u64 = 0x45717569636f7264;
const EQ_SECTION_HASH: u64 = 0x53514569636f7264;
const SECTION_ARGUMENTS: usize = 6;

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
static PAGE_AT: AtomicUsize = AtomicUsize::new(0);
static SECTION_TRAMP: AtomicUsize = AtomicUsize::new(0);
static LABEL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static LABEL_CTOR: AtomicUsize = AtomicUsize::new(0);
static NAV_TRAMP: AtomicUsize = AtomicUsize::new(0);
static NORMALIZE_TRAMP: AtomicUsize = AtomicUsize::new(0);
static PARENT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static PAGE_NAME_TRAMP: AtomicUsize = AtomicUsize::new(0);
static WRITE_STR: AtomicUsize = AtomicUsize::new(0);
static SETTINGS_SCROLL_TRAMP: AtomicUsize = AtomicUsize::new(0);
static OUTER_SCROLL_VALID: AtomicBool = AtomicBool::new(false);
static OUTER_SCROLL_Y: AtomicU32 = AtomicU32::new(0);
static OUTER_VIEWPORT_H: AtomicU32 = AtomicU32::new(0);
static OUTER_SCROLL_RESET: AtomicBool = AtomicBool::new(false);
static SETTINGS_SCROLL_LOGGED: AtomicBool = AtomicBool::new(false);
static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();
static SECTION_TABLE: OnceLock<Mutex<SectionTable>> = OnceLock::new();

struct SectionTable {
    reloc: usize,
    entry: usize,
    native_bytes: Vec<u8>,
    native_ids: Vec<String>,
    eq_entry: [usize; 8],
    page_ids: Box<[u8]>,
    icon_table: usize,
}

fn section_index(location: &str, native_ids: &[String]) -> usize {
    let after = |id: &str, fallback: usize| {
        native_ids
            .iter()
            .position(|other| other == id)
            .map_or(fallback.min(native_ids.len()), |index| index + 1)
    };
    match location {
        "belowGeneral" => after("USER_SETTINGS_USER_SECTION", 1),
        "belowBilling" => after("BILLING", 2),
        "belowExperience" => after("USER_SETTINGS_EXPERIENCE_SECTION", 3),
        "belowGames" => after("USER_SETTINGS_GAMES_AND_APPS_SECTION", 4),
        "bottom" => native_ids.len(),
        _ => 0,
    }
}

fn fill_page_ids(mask: usize, plugin_tabs: usize, out: &mut [u8]) -> usize {
    let mut count = 0;
    for index in 0..PAGE_LABELS.len() {
        if index < CORE_PAGES || mask & (1 << (index - CORE_PAGES)) != 0 {
            out[count] = FIRST_PAGE + index as u8;
            count += 1;
        }
    }
    for slot in 0..plugin_tabs.min(MAX_PLUGIN_TABS) {
        out[count] = FIRST_PAGE + PAGE_LABELS.len() as u8 + slot as u8;
        count += 1;
    }
    count
}

fn sync_plugin_pages(table: &mut SectionTable) {
    let tabs = tabs::plugin_page::tabs();
    table.eq_entry[7] = fill_page_ids(ACTIVE_TABS.load(Ordering::Relaxed), tabs.len(), &mut table.page_ids);
    if table.icon_table == 0 {
        return;
    }
    let default_icon = gpui::Gpui::icon_id(tabs::plugin_page::default_icon()).unwrap_or(0);
    let icons = table.icon_table as *mut u16;
    for slot in 0..MAX_PLUGIN_TABS {
        let page = usize::from(FIRST_PAGE) + PAGE_LABELS.len() + slot;
        let icon = tabs
            .get(slot)
            .and_then(|tab| gpui::Gpui::icon_id(tab.icon))
            .unwrap_or(default_icon);
        unsafe {
            icons.add(page).write(icon);
        }
    }
}

fn write_section_table(table: &mut SectionTable, location: &str) {
    sync_plugin_pages(table);
    let entry = table.eq_entry;
    let count = table.native_bytes.len() / table.entry;
    let index = section_index(location, &table.native_ids).min(count);
    let prefix = index * table.entry;
    let suffix = table.native_bytes.len() - prefix;
    // SAFETY: `table.reloc` is a writable allocation of `table.entry + table.native_bytes.len()`
    // bytes, and callers run either before host threads exist or on the GPUI main thread.
    unsafe {
        let dst = table.reloc as *mut u8;
        if prefix > 0 {
            std::ptr::copy_nonoverlapping(table.native_bytes.as_ptr(), dst, prefix);
        }
        std::ptr::copy_nonoverlapping(
            entry.as_ptr().cast::<u8>(),
            dst.add(prefix),
            table.entry.min(size_of_val(&table.eq_entry)),
        );
        if suffix > 0 {
            std::ptr::copy_nonoverlapping(
                table.native_bytes.as_ptr().add(prefix),
                dst.add(prefix + table.entry),
                suffix,
            );
        }
        if table.entry == size_of_val(&table.eq_entry)
            && crate::api::settings_model::get_or("plugins.Declutter.enabled", false)
            && crate::api::settings_model::get_or("plugins.Declutter.removeBillingSettings", true)
            && let Some(billing) = table.native_ids.iter().position(|id| id == "BILLING")
            && billing < count
        {
            // The last word is the page slice length. Keep the native entry and its id intact.
            let slot = billing + usize::from(billing >= index);
            dst.add((slot + 1) * table.entry - size_of::<usize>())
                .cast::<usize>()
                .write_unaligned(0);
        }
    }
}

pub fn on_ui_thread() -> bool {
    UI_THREAD.get().is_some_and(|&id| id == std::thread::current().id())
}

fn write_pages(lock: &'static Mutex<SectionTable>) {
    let mut table = lock.lock().unwrap_or_else(|err| err.into_inner());
    write_section_table(&mut table, &crate::plugins::settings::location());
    gpui::redraw_workspace();
}

pub(crate) fn plugin_pages_changed() {
    let Some(lock) = SECTION_TABLE.get() else {
        return;
    };
    let on_ui = UI_THREAD.get().is_some_and(|&id| id == std::thread::current().id());
    if on_ui {
        write_pages(lock);
        return;
    }
    let _ = crate::plugin_api::notifications::run_on_app(move |_| write_pages(lock));
}

pub fn apply_section_location() {
    let Some(lock) = SECTION_TABLE.get() else {
        return;
    };
    if on_ui_thread() {
        let mut table = lock.lock().unwrap_or_else(|err| err.into_inner());
        write_section_table(&mut table, &crate::plugins::settings::location());
        let _ = gpui::redraw_view();
        return;
    }
    let _ = crate::plugin_api::notifications::run_on_app(|_| {
        if let Some(lock) = SECTION_TABLE.get() {
            let mut table = lock.lock().unwrap_or_else(|err| err.into_inner());
            write_section_table(&mut table, &crate::plugins::settings::location());
            let _ = gpui::redraw_view();
        }
    });
}

const EQ_ID: &str = "DESKTOP_EQUICORD_SECTION";
const EQ_NAME: &str = "Kittycord Settings";
const FIRST_PAGE: u8 = 31;
const PAGE_LABELS: [(&str, &str, &str); 10] = [
    ("Kittycord", "DESKTOP_EQUICORD", "icons/Settings.svg"),
    ("Plugins", "DESKTOP_EQUICORD_PLUGINS", "icons/PuzzlePiece.svg"),
    ("Themes", "DESKTOP_EQUICORD_THEMES", "icons/PaintPalette.svg"),
    ("Updater", "DESKTOP_EQUICORD_UPDATER", "icons/Download.svg"),
    ("Changelog", "DESKTOP_EQUICORD_CHANGELOG", "icons/Paper.svg"),
    ("Cloud", "DESKTOP_EQUICORD_CLOUD", "icons/Cloud.svg"),
    (
        "Backup & Restore",
        "DESKTOP_EQUICORD_BACKUP_RESTORE",
        "icons/Refresh.svg",
    ),
    ("Startup Timings", "DESKTOP_EQUICORD_STARTUP_TIMINGS", "icons/Clock.svg"),
    (
        "Icon Finder",
        "DESKTOP_EQUICORD_ICON_VIEWER",
        "icons/MagnifyingGlass.svg",
    ),
    (
        "Theme Library",
        "DESKTOP_EQUICORD_THEME_LIBRARY",
        "icons/PaintPalette.svg",
    ),
];
const MAX_PLUGIN_TABS: usize = 4;
const TOTAL_PAGES: usize = PAGE_LABELS.len() + MAX_PLUGIN_TABS;
const END_PAGE: u8 = FIRST_PAGE + TOTAL_PAGES as u8;

const TAB_OWNERS: [&str; 3] = ["StartupTimings", "IconViewer", "ThemeLibrary"];
const CORE_PAGES: usize = PAGE_LABELS.len() - TAB_OWNERS.len();
static ACTIVE_TABS: AtomicUsize = AtomicUsize::new(0);

fn sidebar_icons() -> Vec<&'static str> {
    PAGE_LABELS
        .iter()
        .map(|&(_, _, icon)| icon)
        .chain(std::iter::repeat_n(tabs::plugin_page::default_icon(), MAX_PLUGIN_TABS))
        .collect()
}

pub(crate) fn set_tab(owner: &str, enabled: bool) {
    let Some(index) = TAB_OWNERS.iter().position(|&name| name == owner) else {
        return;
    };
    let bit = 1 << index;
    let old = if enabled {
        ACTIVE_TABS.fetch_or(bit, Ordering::Relaxed)
    } else {
        ACTIVE_TABS.fetch_and(!bit, Ordering::Relaxed)
    };
    if (old & bit != 0) != enabled {
        apply_section_location();
    }
}

pub(crate) fn tab_title(owner: &str) -> Option<&'static str> {
    let index = TAB_OWNERS.iter().position(|&name| name == owner)?;
    (ACTIVE_TABS.load(Ordering::Relaxed) & (1 << index) != 0).then_some(PAGE_LABELS[CORE_PAGES + index].0)
}

pub(crate) fn render_tab(g: &gpui::Gpui, title: &str, scroll: Option<(f32, f32)>) -> gpui::Div {
    let Some(owner) = TAB_OWNERS.into_iter().find(|name| tab_title(name) == Some(title)) else {
        return g.div();
    };
    if let Err(message) = gpui::readiness() {
        return g.text_block(gpui::SharedString::new(owner), gpui::SharedString::new(message));
    }
    if owner == "StartupTimings" {
        return tabs::startup_timings::render(g);
    }
    let Some(tree) = crate::bridge::render_ui(owner, "$tab") else {
        return g.div();
    };
    tabs::plugins::render_ui_node(g, owner, "$tab", &tree, 0, scroll)
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C-unwind" {
    fn eq_section_detour(out: usize, view: *mut u8, a: usize, b: usize, c: usize, d: usize) -> usize;
    fn eq_section_captured_detour(out: usize, id: usize, captures: *const usize) -> usize;
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C-unwind" {
    fn eq_section_detour(view: *mut u8, a: usize, b: usize, c: usize, d: usize) -> usize;
    fn eq_section_captured_detour(id: usize, captures: *const usize) -> usize;
}

// Section render takes stack arguments, so the native path must be a tail jump.
#[cfg(target_arch = "x86_64")]
macro_rules! section_detour {
    ($name:literal, $render:ident, $view:literal $(, $load:literal)?) => {
        global_asm!(
            concat!(".globl ", $name),
            ".p2align 4",
            concat!($name, ":"),
            $($load,)?
            "    mov rax, qword ptr [rip + {page_at}]",
            concat!("    movzx eax, byte ptr [", $view, " + rax]"),
            "    sub eax, {first}",
            "    cmp eax, {count}",
            "    jb 2f",
            "    jmp qword ptr [rip + {tramp}]",
            "2:",
            "    jmp {render}",
            page_at = sym PAGE_AT,
            tramp = sym SECTION_TRAMP,
            render = sym $render,
            first = const FIRST_PAGE,
            count = const TOTAL_PAGES,
        );
    };
}
#[cfg(all(target_arch = "x86_64", windows))]
section_detour!("eq_section_detour", eq_section_render, "rdx");
#[cfg(all(target_arch = "x86_64", not(windows)))]
section_detour!("eq_section_detour", eq_section_render, "rsi");
#[cfg(all(target_arch = "x86_64", windows))]
section_detour!(
    "eq_section_captured_detour",
    eq_section_captured_render,
    "r11",
    "    mov r11, qword ptr [r8]"
);
#[cfg(all(target_arch = "x86_64", not(windows)))]
section_detour!(
    "eq_section_captured_detour",
    eq_section_captured_render,
    "r11",
    "    mov r11, qword ptr [rdx]"
);

#[cfg(target_arch = "aarch64")]
global_asm!(
    ".globl {eq_section_detour}",
    ".p2align 2",
    "{eq_section_detour}:",
    crate::utils::arm64::page_access!("adrp x9, ", "ldr x9, [x9, ", "{page_at}", "]"),
    "    ldrb w10, [x0, x9]",
    "    sub w10, w10, #{first}",
    "    cmp w10, #{count}",
    "    b.lo 2f",
    "3:",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    br x16",
    ".globl {eq_section_captured_detour}",
    "{eq_section_captured_detour}:",
    crate::utils::arm64::page_access!("adrp x9, ", "ldr x9, [x9, ", "{page_at}", "]"),
    "    ldr x11, [x1]",
    "    ldrb w10, [x11, x9]",
    "    sub w10, w10, #{first}",
    "    cmp w10, #{count}",
    "    b.hs 3b",
    "    mov x0, x11",
    "    ldp x3, x4, [x1, #24]",
    "2:",
    "    mov x5, x8",
    "    b {render}",
    page_at = sym PAGE_AT,
    tramp = sym SECTION_TRAMP,
    render = sym eq_section_render,
    first = const FIRST_PAGE,
    count = const TOTAL_PAGES,
    eq_section_detour = sym eq_section_detour,
    eq_section_captured_detour = sym eq_section_captured_detour,
);

fn label_for(page: u8) -> Option<(&'static str, &'static str, u64)> {
    let index = page.wrapping_sub(FIRST_PAGE) as usize;
    if let Some(&(name, id, _)) = PAGE_LABELS.get(index) {
        return Some((name, id, EQ_ID_HASH + index as u64));
    }
    let slot = index
        .checked_sub(PAGE_LABELS.len())
        .filter(|&slot| slot < MAX_PLUGIN_TABS)?;
    match tabs::plugin_page::tab_for_slot(slot) {
        Some(tab) => Some((tab.label, tab.debug_id, EQ_ID_HASH + index as u64)),
        None => Some(("Plugin", "KITTYCORD_PLUGIN_TAB", EQ_ID_HASH + index as u64)),
    }
}

#[cfg(not(target_arch = "aarch64"))]
extern "C" fn eq_label_detour(sret: *mut u8, page: u8) -> *mut u8 {
    // SAFETY: the trampoline and constructor use the host's ABI. The
    // constructor takes the same borrowed name layout as the original label function.
    unsafe {
        if let Some((name, id, hash)) = label_for(page) {
            let text = [name.as_ptr() as usize, name.len(), 1, 0];
            let ctor: extern "C" fn(*mut u8, *const u8, usize, u64, &[usize; 4]) =
                transmute(LABEL_CTOR.load(Ordering::Relaxed));
            ctor(sret, id.as_ptr(), id.len(), hash, &text);
            sret
        } else {
            let original: extern "C" fn(*mut u8, u8) -> *mut u8 = transmute(LABEL_TRAMP.load(Ordering::Relaxed));
            original(sret, page)
        }
    }
}

#[cfg(target_arch = "aarch64")]
global_asm!(
    ".globl {eq_label_entry}",
    ".p2align 2",
    "{eq_label_entry}:",
    "    mov x1, x8",
    "    b {eq_label_detour_arm64}",
    eq_label_entry = sym eq_label_entry,
    eq_label_detour_arm64 = sym eq_label_detour_arm64,
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_label_entry();
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
extern "C" fn eq_label_detour_arm64(page: u8, sret: *mut u8) -> crate::utils::arm64::Pair {
    // SAFETY: the trampoline and constructor use the host's ABI (sret in x8).
    unsafe {
        if let Some((name, id, hash)) = label_for(page) {
            let text = [name.as_ptr() as usize, name.len(), 1, 0];
            let ctor = LABEL_CTOR.load(Ordering::Relaxed);
            crate::utils::arm64::call_sret(
                ctor,
                sret,
                [
                    id.as_ptr() as usize,
                    id.len(),
                    hash as usize,
                    &text as *const [usize; 4] as usize,
                    0,
                    0,
                    0,
                    0,
                ],
            )
        } else {
            let tramp = LABEL_TRAMP.load(Ordering::Acquire);
            crate::utils::arm64::call_sret(tramp, sret, [usize::from(page), 0, 0, 0, 0, 0, 0, 0])
        }
    }
}

// Run custom pages through the original's shared dev-page arm, then restore the
// active page so each Equicord tab keeps its own identity.
extern "C-unwind" fn eq_nav_detour(view: *mut u8, context: usize) {
    // SAFETY: the trampoline runs the original nav bridge with the same ABI, and
    // the settings locator found the active-page field it reads.
    unsafe {
        let original: extern "C-unwind" fn(*mut u8, usize) = transmute(NAV_TRAMP.load(Ordering::Relaxed));
        let active = view.add(PAGE_AT.load(Ordering::Relaxed));
        let page = *active;
        if !(FIRST_PAGE..END_PAGE).contains(&page) {
            return original(view, context);
        }
        struct RestorePage {
            active: *mut u8,
            page: u8,
        }
        impl Drop for RestorePage {
            fn drop(&mut self) {
                // SAFETY: `active` remains valid for the duration of `eq_nav_detour`.
                unsafe {
                    *self.active = self.page;
                }
            }
        }
        *active = 24;
        let _restore = RestorePage { active, page };
        original(view, context);
    }
}

// Phoenix folds Account's sub-pages 4..=7 into Account with `page & 0x1c == 4`,
// which also matches our pages 36..=39. Keep our range out of both lookups.
extern "C" fn eq_normalize_detour(page: u32) -> u32 {
    if (FIRST_PAGE..END_PAGE).contains(&(page as u8)) {
        return page & 0xff;
    }
    // SAFETY: the trampoline runs the original normalizer with the same ABI.
    let original: extern "C" fn(u32) -> u32 = unsafe { transmute(NORMALIZE_TRAMP.load(Ordering::Relaxed)) };
    original(page)
}

extern "C" fn eq_parent_detour(page: u32) -> u32 {
    if (FIRST_PAGE..END_PAGE).contains(&(page as u8)) {
        return 0xff;
    }
    // SAFETY: the trampoline runs the original parent lookup with the same ABI.
    let original: extern "C" fn(u32) -> u32 = unsafe { transmute(PARENT_TRAMP.load(Ordering::Relaxed)) };
    original(page)
}

// The page's Debug impl, which the gear menu formats into each row's element id.
// Newer Rust toolchains lower fieldless-enum Debug impls to a 4-arg space-delimited
// helper `(formatter, table_ptr, table_len, offset) -> bool`; passing `0` as the 4th
// arg works for both the 4-arg helper (writes the full space-free `id`) and the older
// 3-arg `Formatter::write_str(formatter, ptr, len)` (which ignores the 4th register).
extern "C" fn eq_page_name_detour(page: *const u8, formatter: usize) -> bool {
    // SAFETY: Phoenix passes a live page and Formatter, and the trampoline and
    // write_str use the host's ABI.
    unsafe {
        let value = *page;
        let index = value.wrapping_sub(FIRST_PAGE) as usize;
        let id = PAGE_LABELS.get(index).map(|&(_, id, _)| id).or_else(|| {
            index
                .checked_sub(PAGE_LABELS.len())
                .filter(|&slot| slot < MAX_PLUGIN_TABS)
                .map(|slot| tabs::plugin_page::tab_for_slot(slot).map_or("KITTYCORD_PLUGIN_TAB", |tab| tab.debug_id))
        });
        if let Some(id) = id {
            let write_str: extern "C" fn(usize, *const u8, usize, usize) -> bool =
                transmute(WRITE_STR.load(Ordering::Relaxed));
            return write_str(formatter, id.as_ptr(), id.len(), 0);
        }
        let original: extern "C" fn(*const u8, usize) -> bool = transmute(PAGE_NAME_TRAMP.load(Ordering::Relaxed));
        original(page, formatter)
    }
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn eq_section_render(
    sret: *mut u8,
    view: *mut u8,
    _a: usize,
    _b: usize,
    window: *mut core::ffi::c_void,
    cx: *const *mut core::ffi::c_void,
) -> *mut u8 {
    render_section(sret, view, window, cx);
    sret
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn eq_section_captured_render(sret: *mut u8, _id: usize, captures: *const usize) -> *mut u8 {
    // SAFETY: the settings locator found the view, window and context at these capture slots.
    let [view, _, _, window, cx] = unsafe { *captures.cast::<[usize; 5]>() };
    render_section(sret, view as *mut u8, window as *mut _, cx as *const _);
    sret
}

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn eq_section_render(
    view: *mut u8,
    _a: usize,
    _b: usize,
    window: *mut core::ffi::c_void,
    cx: *const *mut core::ffi::c_void,
    sret: *mut u8,
) {
    render_section(sret, view, window, cx);
}

fn render_section(sret: *mut u8, view: *mut u8, window: *mut core::ffi::c_void, cx: *const *mut core::ffi::c_void) {
    let _ = UI_THREAD.set(std::thread::current().id());
    let g = gpui::Gpui::new(IMAGE_BASE.load(Ordering::Relaxed));
    // SAFETY: the settings locator found the active-page field used by the detour.
    let page = unsafe { *view.add(PAGE_AT.load(Ordering::Relaxed)) };
    // SAFETY: the section's context argument starts with the app pointer.
    let app = unsafe { *cx };
    gpui::remember_settings_view(gpui::Gpui::rendered_view_id(window));
    let content = gpui::render_with_app(app, || {
        gpui::remember_workspace(view, app);
        gpui::with_window(app, window, || {
            match PAGE_LABELS.get(page.wrapping_sub(FIRST_PAGE) as usize) {
                Some(&(name, "DESKTOP_EQUICORD", _)) => render_when_ready(&g, name, tabs::equicord::render),
                Some(&(name, "DESKTOP_EQUICORD_PLUGINS", _)) => render_when_ready(&g, name, tabs::plugins::render),
                Some(&(name, "DESKTOP_EQUICORD_THEMES", _)) => render_when_ready(&g, name, tabs::themes::render),
                Some(&(name, "DESKTOP_EQUICORD_UPDATER", _)) => render_when_ready(&g, name, tabs::updater::render),
                Some(&(name, "DESKTOP_EQUICORD_CHANGELOG", _)) => render_when_ready(&g, name, tabs::changelog::render),
                Some(&(name, "DESKTOP_EQUICORD_CLOUD", _)) => render_when_ready(&g, name, tabs::cloud::render),
                Some(&(name, "DESKTOP_EQUICORD_BACKUP_RESTORE", _)) => {
                    render_when_ready(&g, name, tabs::backup_restore::render)
                }
                Some(&(name, ..)) => render_tab(&g, name, outer_scroll()),
                None => {
                    let index = page.wrapping_sub(FIRST_PAGE) as usize;
                    match index
                        .checked_sub(PAGE_LABELS.len())
                        .filter(|&slot| slot < MAX_PLUGIN_TABS)
                        .and_then(tabs::plugin_page::tab_for_slot)
                    {
                        Some(tab) => render_plugin_page(&g, tab),
                        None if index < TOTAL_PAGES => g.text_block(
                            gpui::SharedString::new("Plugin page"),
                            gpui::SharedString::new("This page is not available."),
                        ),
                        None => g.div(),
                    }
                }
            }
        })
    });
    g.into_any(content, sret);
}

fn render_when_ready(g: &gpui::Gpui, title: &'static str, render: fn(&gpui::Gpui) -> gpui::Div) -> gpui::Div {
    match gpui::readiness() {
        Ok(()) => render(g),
        Err(message) => g.text_block(gpui::SharedString::new(title), gpui::SharedString::new(message)),
    }
}

fn render_plugin_page(g: &gpui::Gpui, tab: tabs::plugin_page::PluginTab) -> gpui::Div {
    match gpui::readiness() {
        Ok(()) => tabs::plugin_page::render(g, &tab),
        Err(message) => g.text_block(gpui::SharedString::new(tab.label), gpui::SharedString::new(message)),
    }
}

/// Locate Phoenix's native `user-settings-content` outer scroll container renderer (zero hex).
/// The outer content renderer references `"user-settings-content"` without `"user-settings-content-anchor"`
/// and receives `x1 = &gpui::ScrollHandle`.
pub fn locate_settings_content_scroll(image: &Image) -> Result<usize, String> {
    let mut with_content: Vec<usize> = image
        .find(b"user-settings-content")
        .into_iter()
        .filter(|&at| image.read(at, 22) != Some(b"user-settings-content-"))
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    with_content.sort_unstable();
    with_content.dedup();

    let mut with_anchor: Vec<usize> = image
        .find(b"user-settings-content-anchor")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    with_anchor.sort_unstable();
    with_anchor.dedup();

    let hits: Vec<usize> = with_content.into_iter().filter(|f| !with_anchor.contains(f)).collect();
    match hits[..] {
        [target] => Ok(target),
        _ => Err(format!(
            "user-settings-content scroll renderer not unique ({} matches)",
            hits.len()
        )),
    }
}

extern "C" fn eq_capture_settings_scroll(handle_ptr: *const *mut usize) {
    if handle_ptr.is_null() || (handle_ptr as usize) < 0x10000 || (handle_ptr as usize) & 7 != 0 {
        return;
    }
    // SAFETY: `handle_ptr` is a live `&gpui::ScrollHandle` passed to Phoenix's
    // `user-settings-content` renderer on the GPUI main thread. We inspect it only during
    // this call without retaining the `Rc` (avoiding any refcount leak or dangling pointer).
    // `ScrollHandle` wraps `Rc<RefCell<ScrollHandleState>>` where:
    //   +0x00: strong: Cell<usize>
    //   +0x08: weak: Cell<usize>
    //   +0x10: borrow: Cell<isize>
    //   +0x40: offset: Rc<RefCell<Point<Pixels>>>
    //   +0x50: bounds: Bounds<Pixels> (bounds.size.height at +0x5c)
    unsafe {
        let rc = *handle_ptr;
        if rc.is_null() || (rc as usize) < 0x10000 || (rc as usize) & 7 != 0 {
            return;
        }
        let strong = *rc;
        let weak = *rc.add(1);
        let borrow = *(rc.add(2) as *const isize);
        if strong == 0 || strong > 100_000 || weak == 0 || weak > 100_000 || borrow != 0 {
            return;
        }
        let offset_rc = *rc.add(8) as *mut u8;
        if offset_rc.is_null() || (offset_rc as usize) < 0x10000 || (offset_rc as usize) & 7 != 0 {
            return;
        }
        let offset = gpui::ScrollOffset::new(offset_rc);
        let offset_strong = offset.strong();
        if offset_strong == 0 || offset_strong > 100_000 {
            return;
        }
        let offset_borrow = offset.borrow();
        if offset_borrow == 0 && OUTER_SCROLL_RESET.swap(false, Ordering::AcqRel) {
            offset.reset();
        }
        if offset_borrow < 0 {
            return;
        }
        let raw_y = offset.y();
        if !raw_y.is_finite() {
            return;
        }
        let raw_h = (rc as *const u8).add(0x5c).cast::<f32>().read();
        let viewport_h = if raw_h.is_finite() && (240.0..=4000.0).contains(&raw_h) {
            raw_h
        } else {
            860.0
        };
        OUTER_SCROLL_Y.store((-raw_y).max(0.0).to_bits(), Ordering::Relaxed);
        OUTER_VIEWPORT_H.store(viewport_h.to_bits(), Ordering::Relaxed);
        OUTER_SCROLL_VALID.store(true, Ordering::Release);
        if !SETTINGS_SCROLL_LOGGED.swap(true, Ordering::Relaxed) {
            crate::log(&format!(
                "settings: captured live outer ScrollHandle (viewport={viewport_h:.0}px)"
            ));
        }
    }
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn settings_scroll_detour(
    out: usize,
    a: usize,
    handle: *const *mut usize,
    c: usize,
    d: usize,
) -> usize {
    eq_capture_settings_scroll(handle);
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize, usize, *const *mut usize, usize, usize) -> usize =
        unsafe { transmute(SETTINGS_SCROLL_TRAMP.load(Ordering::Acquire)) };
    original(out, a, handle, c, d)
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_settings_scroll_entry();
}

#[cfg(target_arch = "aarch64")]
global_asm!(
    ".globl {eq_settings_scroll_entry}",
    ".p2align 2",
    "{eq_settings_scroll_entry}:",
    "    stp x29, x30, [sp, #-96]!",
    "    mov x29, sp",
    "    stp x0, x1, [sp, #16]",
    "    stp x2, x3, [sp, #32]",
    "    stp x4, x5, [sp, #48]",
    "    stp x6, x7, [sp, #64]",
    "    str x8, [sp, #80]",
    "    mov x0, x1",
    "    bl {capture}",
    "    ldr x8, [sp, #80]",
    "    ldp x6, x7, [sp, #64]",
    "    ldp x4, x5, [sp, #48]",
    "    ldp x2, x3, [sp, #32]",
    "    ldp x0, x1, [sp, #16]",
    "    ldp x29, x30, [sp], #96",
    crate::utils::arm64::load_trampoline!("{tramp}"),
    "    br x16",
    capture = sym eq_capture_settings_scroll,
    tramp = sym SETTINGS_SCROLL_TRAMP,
    eq_settings_scroll_entry = sym eq_settings_scroll_entry,
);

/// Returns `(scroll_y, viewport_height)` from Phoenix's native outer `user-settings-content`
/// `ScrollHandle` captured during the current Settings render pass.
pub fn outer_scroll() -> Option<(f32, f32)> {
    if !OUTER_SCROLL_VALID.load(Ordering::Acquire) {
        return None;
    }
    let y = f32::from_bits(OUTER_SCROLL_Y.load(Ordering::Relaxed)) / crate::components::gpui::zoom();
    let h = f32::from_bits(OUTER_VIEWPORT_H.load(Ordering::Relaxed)) / crate::components::gpui::zoom();
    Some((y, h))
}

/// Schedules a reset of Phoenix's outer Settings scroll pane back to the top (`y = 0.0`)
/// on the next `user-settings-content` render pass.
pub fn reset_outer_scroll() {
    OUTER_SCROLL_Y.store(0.0f32.to_bits(), Ordering::Relaxed);
    OUTER_SCROLL_RESET.store(true, Ordering::Release);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Site {
    IconRead,
    TableStart,
    TableEnd,
    Bound,
    LastSectionTest,
}

impl Site {
    fn name(self) -> &'static str {
        match self {
            Site::IconRead => "icon read",
            Site::TableStart => "table start",
            Site::TableEnd => "table end",
            Site::Bound => "loop bound",
            Site::LastSectionTest => "last section test",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Write {
    site: Site,
    at: usize,
    original: Vec<u8>,
    value: Vec<u8>,
}

impl fmt::Display for Write {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {:#x}", self.site.name(), self.at)
    }
}

fn lea_write(site: Site, lea: usize, from: usize, to: usize) -> Result<Write, String> {
    let rip = (lea + 7) as i64;
    let disp = |target: usize| {
        i32::try_from(target as i64 - rip)
            .map(|disp| disp.to_le_bytes().to_vec())
            .map_err(|_| format!("{} at {lea:#x} cannot reach {target:#x}", site.name()))
    };
    Ok(Write {
        site,
        at: lea + 3,
        original: disp(from)?,
        value: disp(to)?,
    })
}

fn section_plan(s: &gpui::Sidebar, reloc: usize, icon_table: usize) -> Result<Vec<Write>, String> {
    let relocated_end = reloc + s.entry + (s.table_end - s.table);
    let mut plan = s
        .icon_sites
        .iter()
        .map(|&lea| lea_write(Site::IconRead, lea, s.icon_table, icon_table))
        .collect::<Result<Vec<_>, _>>()?;
    for read in &s.table_reads {
        plan.push(lea_write(Site::TableStart, read.start, s.table, reloc)?);
        for &lea in &read.ends {
            plan.push(lea_write(Site::TableEnd, lea, s.table_end, relocated_end)?);
        }
    }
    plan.extend(s.bounds.iter().map(|bound| Write {
        site: Site::Bound,
        at: bound.at,
        original: bound.limit.to_le_bytes().to_vec(),
        value: (bound.limit + s.entry as u32).to_le_bytes().to_vec(),
    }));
    plan.extend(s.last_section_tests.iter().map(|&at| Write {
        site: Site::LastSectionTest,
        at,
        original: vec![s.last_section],
        value: vec![s.last_section + 1],
    }));
    Ok(plan)
}

trait Code {
    fn read(&self, at: usize, len: usize) -> Option<&[u8]>;
    unsafe fn write(&mut self, at: usize, bytes: &[u8]) -> bool;
}

struct Host<'a>(&'a Image);

impl Code for Host<'_> {
    fn read(&self, at: usize, len: usize) -> Option<&[u8]> {
        self.0.read(at, len)
    }

    unsafe fn write(&mut self, at: usize, bytes: &[u8]) -> bool {
        sys::write_code(at, bytes)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Rollback {
    Done,
    Stopped { at: usize },
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    NotLocated { write: usize, found: Option<Vec<u8>> },
    Failed { write: usize, rollback: Rollback },
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Refusal {
    fn describe(&self, plan: &[Write]) -> String {
        let named = |index: usize| format!("write {} of {} ({})", index + 1, plan.len(), plan[index]);
        match self {
            Refusal::NotLocated {
                write,
                found: Some(found),
            } => format!(
                "section table {} refused, the bytes there are {}, not the {} the locator decoded, so nothing was written",
                named(*write),
                hex(found),
                hex(&plan[*write].original)
            ),
            Refusal::NotLocated { write, found: None } => format!(
                "section table {} refused, it is outside the image, so nothing was written",
                named(*write)
            ),
            Refusal::Failed {
                write,
                rollback: Rollback::Done,
            } => format!(
                "section table {} failed, the writes before it were rolled back",
                named(*write)
            ),
            Refusal::Failed {
                write,
                rollback: Rollback::Stopped { at },
            } => format!(
                "section table {} failed and rollback stopped at {}, so these writes stay: {}",
                named(*write),
                named(*at),
                plan[..=*at]
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

unsafe fn apply(code: &mut impl Code, plan: &[Write]) -> Result<(), Refusal> {
    for (write, planned) in plan.iter().enumerate() {
        let found = code.read(planned.at, planned.original.len());
        if found != Some(&planned.original[..]) {
            return Err(Refusal::NotLocated {
                write,
                found: found.map(<[u8]>::to_vec),
            });
        }
    }
    for (write, planned) in plan.iter().enumerate() {
        if code.write(planned.at, &planned.value) {
            continue;
        }
        for (at, earlier) in plan[..write].iter().enumerate().rev() {
            if !code.write(earlier.at, &earlier.original) {
                return Err(Refusal::Failed {
                    write,
                    rollback: Rollback::Stopped { at },
                });
            }
        }
        return Err(Refusal::Failed {
            write,
            rollback: Rollback::Done,
        });
    }
    Ok(())
}

fn addresses(found: &[usize]) -> String {
    match found {
        [] => "none".to_owned(),
        _ => found.iter().map(|at| format!("{at:#x}")).collect::<Vec<_>>().join(", "),
    }
}

fn arm64_adrp_add_writes(image: &Image, site: Site, at: usize, next: usize) -> Result<[Write; 2], String> {
    let adrp_bytes = image.read(at, 4).ok_or("adrp site outside image")?;
    let adrp_word = u32::from_le_bytes(adrp_bytes.try_into().unwrap());
    let Ins::Adrp { rd, .. } = arm64::decode(adrp_word, at) else {
        return Err(format!("expected adrp at {at:#x}"));
    };
    let (add_site, add_word, add_rd) = (1..=4)
        .find_map(|i| {
            let pc = at + i * 4;
            let bytes = image.read(pc, 4)?;
            let word = u32::from_le_bytes(bytes.try_into().ok()?);
            match arm64::decode(word, pc) {
                Ins::Add {
                    rd: add_rd,
                    rn,
                    flags: false,
                    ..
                } if rn == rd => Some((pc, word, add_rd)),
                _ => None,
            }
        })
        .ok_or_else(|| format!("matching add after adrp at {at:#x} missing"))?;
    let new_adrp = arm64::encode_adrp(at, rd, next & !0xfff)
        .ok_or_else(|| format!("relocated table {next:#x} out of adrp range of {at:#x}"))?;
    let new_add = arm64::encode_add_imm(add_rd, rd, (next & 0xfff) as u16)
        .ok_or_else(|| format!("invalid add immediate for {next:#x}"))?;
    Ok([
        Write {
            site,
            at,
            original: adrp_word.to_le_bytes().to_vec(),
            value: new_adrp.to_le_bytes().to_vec(),
        },
        Write {
            site,
            at: add_site,
            original: add_word.to_le_bytes().to_vec(),
            value: new_add.to_le_bytes().to_vec(),
        },
    ])
}

fn arm64_section_plan(image: &Image, s: &gpui::Sidebar, reloc: usize, icon_table: usize) -> Result<Vec<Write>, String> {
    let mut plan = Vec::new();
    for &at in &s.icon_sites {
        plan.extend(arm64_adrp_add_writes(image, Site::IconRead, at, icon_table)?);
    }
    for &at in &s.icon_offset_sites {
        plan.extend(arm64_adrp_add_writes(image, Site::IconRead, at, icon_table + 2)?);
    }
    for read in &s.table_reads {
        plan.extend(arm64_adrp_add_writes(image, Site::TableStart, read.start, reloc)?);
    }
    for &bound in &s.bounds {
        let at = bound.at;
        let bytes = image.read(at, 4).ok_or("bound outside image")?;
        let word = u32::from_le_bytes(bytes.try_into().unwrap());
        let wide = word >> 31 == 1;
        let next_word = match arm64::decode(word, at) {
            Ins::Add {
                rd: 31,
                rn,
                imm,
                flags: true,
            } if imm < 0 => u16::try_from((-imm) as usize + s.entry)
                .ok()
                .and_then(|next| arm64::encode_cmp_imm(rn, next, wide)),
            Ins::Add {
                rd,
                rn,
                imm,
                flags: false,
            } if imm >= 0 => u16::try_from(imm as usize + s.entry)
                .ok()
                .and_then(|next| arm64::encode_add_imm(rd, rn, next)),
            Ins::Mov { rd, imm } => u16::try_from(imm as usize + s.entry)
                .ok()
                .and_then(|next| arm64::encode_movz(rd, next, wide)),
            _ => None,
        }
        .ok_or_else(|| format!("unsupported arm64 bound instruction at {at:#x}"))?;
        plan.push(Write {
            site: Site::Bound,
            at,
            original: word.to_le_bytes().to_vec(),
            value: next_word.to_le_bytes().to_vec(),
        });
    }
    for &at in &s.last_section_tests {
        let bytes = image.read(at, 4).ok_or("last section test outside image")?;
        let word = u32::from_le_bytes(bytes.try_into().unwrap());
        let wide = word >> 31 == 1;
        let Ins::Add {
            rd: 31,
            rn,
            imm,
            flags: true,
        } = arm64::decode(word, at)
        else {
            return Err(format!("expected cmp at {at:#x}"));
        };
        let next_word = arm64::encode_cmp_imm(rn, ((-imm) as usize + 1) as u16, wide)
            .ok_or_else(|| format!("last section cmp out of range at {at:#x}"))?;
        plan.push(Write {
            site: Site::LastSectionTest,
            at,
            original: word.to_le_bytes().to_vec(),
            value: next_word.to_le_bytes().to_vec(),
        });
    }
    Ok(plan)
}

fn install_section(image: &Image, s: &gpui::Sidebar) -> Result<String, String> {
    let native = s.table_end - s.table;
    let section_size = s.entry + native;
    let reloc = sys::alloc_data_near(s.render, section_size + usize::from(END_PAGE) * 2);
    if reloc == 0 {
        return Err("section table alloc failed".to_owned());
    }

    let icon_table = reloc + section_size;
    let plan = if image.arm64 {
        arm64_section_plan(image, s, reloc, icon_table)?
    } else {
        section_plan(s, reloc, icon_table)?
    };
    let page_ids: Box<[u8]> = vec![0u8; TOTAL_PAGES].into_boxed_slice();
    let entry = [
        0,
        EQ_ID.as_ptr() as usize,
        EQ_ID.len(),
        EQ_NAME.as_ptr() as usize,
        EQ_NAME.len(),
        EQ_SECTION_HASH as usize,
        page_ids.as_ptr() as usize,
        PAGE_LABELS.len(),
    ];
    let mut native_bytes = vec![0u8; native];
    let mut native_ids = Vec::with_capacity(native / s.entry);
    // SAFETY: the allocation fits both tables. The native sections contain
    // absolute pointers already relocated by the host loader.
    unsafe {
        std::ptr::copy_nonoverlapping(s.table as *const u8, native_bytes.as_mut_ptr(), native);
        for chunk in native_bytes.chunks_exact(s.entry) {
            let id = if chunk.len() >= 24 {
                let ptr = usize::from_le_bytes(chunk[8..16].try_into().unwrap_or([0; 8]));
                let len = usize::from_le_bytes(chunk[16..24].try_into().unwrap_or([0; 8]));
                (ptr != 0 && len <= 128)
                    .then(|| image.read(ptr, len))
                    .flatten()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .unwrap_or_default()
                    .to_owned()
            } else {
                String::new()
            };
            native_ids.push(id);
        }
        let icons = icon_table as *mut u16;
        std::ptr::copy_nonoverlapping(s.icon_table as *const u16, icons, usize::from(FIRST_PAGE));
        let copied = s.icons.len().min(usize::from(END_PAGE) - usize::from(FIRST_PAGE));
        std::ptr::copy_nonoverlapping(s.icons.as_ptr(), icons.add(usize::from(FIRST_PAGE)), copied);
        let default_icon = gpui::Gpui::icon_id(tabs::plugin_page::default_icon()).unwrap_or(0);
        for page in (usize::from(FIRST_PAGE) + copied)..usize::from(END_PAGE) {
            icons.add(page).write(default_icon);
        }
        let mut table = SectionTable {
            reloc,
            entry: s.entry,
            native_bytes,
            native_ids,
            eq_entry: entry,
            page_ids,
            icon_table,
        };
        write_section_table(&mut table, &crate::plugins::settings::location());
        let _ = SECTION_TABLE.set(Mutex::new(table));
    }

    // SAFETY: every write is a lea/adrp+add or cmp immediate the locator decoded in Phoenix's code,
    // apply writes none of them until each one holds the bytes the locator decoded there, and Phoenix has
    // no thread yet.
    unsafe { apply(&mut Host(image), &plan) }.map_err(|refusal| refusal.describe(&plan))?;
    let reads: Vec<usize> = s
        .icon_sites
        .iter()
        .copied()
        .chain(s.icon_offset_sites.iter().copied())
        .chain(
            s.table_reads
                .iter()
                .flat_map(|read| std::iter::once(read.start).chain(read.ends.iter().copied())),
        )
        .collect();
    let native = match &s.native_starts[..] {
        [] => "no read left native".to_owned(),
        found => format!("reads at {} left native (use unknown)", addresses(found)),
    };
    Ok(format!(
        "settings: Kittycord section installed, reads at {} redirected, bounds at {} moved, last section tests at {} moved, {native}",
        addresses(&reads),
        addresses(&s.bounds.iter().map(|bound| bound.at).collect::<Vec<_>>()),
        addresses(&s.last_section_tests)
    ))
}

pub struct Installed {
    pub status: String,
}

pub fn install(image: &Image) -> Result<Installed, String> {
    IMAGE_BASE.store(image.base, Ordering::Relaxed);
    let sidebar = gpui::sidebar(image, &sidebar_icons())?;
    if sidebar.last_native_page >= FIRST_PAGE {
        return Err(format!(
            "Phoenix has a settings page {}, and Kittycord's pages start at {FIRST_PAGE}",
            sidebar.last_native_page
        ));
    }
    if image.read(sidebar.icon_table, usize::from(FIRST_PAGE) * 2).is_none() {
        return Err("sidebar icon table outside image".to_owned());
    }
    gpui::install(image)?;
    if let Err(err) = gpui::prepare_modals(image, sidebar.render) {
        crate::log(&format!("settings: plugin modals unavailable: {err}"));
    }
    let (section_detour, forwarded) = match sidebar.view {
        gpui::SectionView::Argument => (eq_section_detour as *const () as usize, SECTION_ARGUMENTS),
        gpui::SectionView::Captured => (eq_section_captured_detour as *const () as usize, 3),
    };
    arguments::forwards(image, sidebar.render, forwarded).map_err(|refusal| refusal.describe("section render"))?;
    PAGE_AT.store(sidebar.page_at, Ordering::Relaxed);
    LABEL_CTOR.store(sidebar.label_ctor, Ordering::Relaxed);
    WRITE_STR.store(sidebar.write_str, Ordering::Relaxed);

    #[cfg(not(target_arch = "aarch64"))]
    let label_detour = eq_label_detour as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let label_detour = eq_label_entry as *const () as usize;
    let hooks: [(&str, usize, usize, &AtomicUsize); 6] = [
        ("section render", sidebar.render, section_detour, &SECTION_TRAMP),
        ("label", sidebar.label, label_detour, &LABEL_TRAMP),
        (
            "nav bridge",
            sidebar.nav,
            eq_nav_detour as *const () as usize,
            &NAV_TRAMP,
        ),
        (
            "page normalizer",
            sidebar.normalize,
            eq_normalize_detour as *const () as usize,
            &NORMALIZE_TRAMP,
        ),
        (
            "parent page",
            sidebar.parent,
            eq_parent_detour as *const () as usize,
            &PARENT_TRAMP,
        ),
        (
            "page name",
            sidebar.page_name,
            eq_page_name_detour as *const () as usize,
            &PAGE_NAME_TRAMP,
        ),
    ];
    // SAFETY: each located target starts a relocatable function with the detour's ABI, and this runs before
    // Phoenix has a thread.
    unsafe { Hook::install_all(&hooks.map(|(_, target, detour, slot)| (target, detour, slot))) }
        .map_err(|(position, err)| format!("{} {err}", hooks[position].0))?;

    let status = install_section(image, &sidebar)
        .map_err(|err| format!("{err}. The {} page hooks stay installed", hooks.len()))?;

    #[cfg(target_arch = "aarch64")]
    let (located, detour) = (
        locate_settings_content_scroll(image),
        eq_settings_scroll_entry as *const () as usize,
    );
    #[cfg(target_arch = "x86_64")]
    let (located, detour) = (
        locate_settings_content_scroll(image).and_then(|target| {
            arguments::forwards(image, target, 5)
                .map(|()| target)
                .map_err(|refusal| refusal.describe("the user-settings-content scroll renderer"))
        }),
        settings_scroll_detour as *const () as usize,
    );
    match located {
        Ok(target) => {
            // SAFETY: `target` takes `&gpui::ScrollHandle` in `x1` on arm64, where `_eq_settings_scroll_entry`
            // preserves all registers, and as its third argument on x86-64, where the detour forwards the five
            // arguments the check counted.
            match unsafe { Hook::install(target, detour, &SETTINGS_SCROLL_TRAMP) } {
                Ok(hook) => {
                    std::mem::forget(hook);
                    crate::log(&format!(
                        "settings: outer content scroll handle hooked at {:#x}",
                        target - image.base
                    ));
                }
                Err(err) => crate::log(&format!("settings: outer scroll hook failed: {err}")),
            }
        }
        Err(err) => crate::log(&format!("settings: outer scroll locator: {err}")),
    }

    Ok(Installed { status })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_settings_content_scroll_hook() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate_settings_content_scroll(&image).expect("settings content scroll renderer");
            if !image.arm64 {
                assert_eq!(arguments::forwards(&image, target, 5), Ok(()), "{variable}");
            }
            Pins::open(&image, "settings.scroll").address("renderer", target);
        }
    }

    #[test]
    fn hiding_a_tab_preserves_the_other_page_ids() {
        let mut ids = [0u8; TOTAL_PAGES];
        assert_eq!(fill_page_ids(0, 0, &mut ids), 7);
        assert_eq!(ids[..7], [31, 32, 33, 34, 35, 36, 37]);
        assert_eq!(fill_page_ids(5, 1, &mut ids), 10);
        assert_eq!(ids[..10], [31, 32, 33, 34, 35, 36, 37, 38, 40, 41]);
        assert_eq!(fill_page_ids(7, 4, &mut ids), TOTAL_PAGES);
    }

    #[test]
    fn page_icons_are_native() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let sidebar = gpui::sidebar(&image, &sidebar_icons());
            assert!(sidebar.is_ok(), "{variable}: {:?}", sidebar.err());
        }
    }

    fn target(write: &Write, bytes: &[u8]) -> usize {
        let disp = i32::from_le_bytes(bytes.try_into().unwrap());
        (write.at as i64 + 4 + i64::from(disp)) as usize
    }

    #[test]
    fn the_write_plan_moves_reads_then_bounds_then_tests_from_the_bytes_in_the_image() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let sidebar = gpui::sidebar(&image, &PAGE_LABELS.map(|(_, _, icon)| icon)).unwrap();
            assert_eq!(sidebar.entry, 0x40, "{variable}");
            assert_eq!(sidebar.table_end, sidebar.table + 0x180, "{variable}");
            let reloc = sidebar.table + 0x10_0000;
            let icon_table = reloc + 0x800;
            let plan = section_plan(&sidebar, reloc, icon_table).unwrap();
            let rank = |site: Site| match site {
                Site::IconRead | Site::TableStart | Site::TableEnd => 0,
                Site::Bound => 1,
                Site::LastSectionTest => 2,
            };
            assert!(
                plan.windows(2).all(|pair| rank(pair[0].site) <= rank(pair[1].site)),
                "{variable}: {plan:?}"
            );
            // Canary 2.0.101441 bounds every loop by index and has no end pointer to move.
            for site in [Site::IconRead, Site::TableStart, Site::Bound, Site::LastSectionTest] {
                assert!(
                    plan.iter().any(|write| write.site == site),
                    "{variable}: no {}",
                    site.name()
                );
            }
            let mut start = None;
            for write in &plan {
                assert_eq!(
                    image.read(write.at, write.original.len()),
                    Some(&write.original[..]),
                    "{variable}: {write}"
                );
                match write.site {
                    Site::IconRead => {
                        assert_eq!(
                            target(write, &write.original),
                            sidebar.icon_table,
                            "{variable}: {write}"
                        );
                        assert_eq!(target(write, &write.value), icon_table, "{variable}: {write}");
                    }
                    Site::TableStart => {
                        assert_eq!(target(write, &write.original), sidebar.table, "{variable}: {write}");
                        assert_eq!(target(write, &write.value), reloc, "{variable}: {write}");
                        start = Some(write.at);
                    }
                    Site::TableEnd => {
                        assert!(
                            start.is_some_and(|start| start < write.at && write.at < start + 0x20),
                            "{variable}: {write} does not follow its table start"
                        );
                        assert_eq!(
                            target(write, &write.original),
                            sidebar.table + 0x180,
                            "{variable}: {write}"
                        );
                        assert_eq!(target(write, &write.value), reloc + 0x1c0, "{variable}: {write}");
                    }
                    Site::Bound => {
                        let limit = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap());
                        assert_eq!(
                            limit(&write.value),
                            limit(&write.original) + 0x40,
                            "{variable}: {write}"
                        );
                    }
                    Site::LastSectionTest => {
                        assert_eq!(
                            (&write.original[..], &write.value[..]),
                            (&[5][..], &[6][..]),
                            "{variable}: {write}"
                        );
                    }
                }
                if write.site != Site::TableEnd {
                    start = start.filter(|_| write.site == Site::TableStart);
                }
            }
            Pins::open(&image, "settings.writes").addresses("operands", plan.iter().map(|write| write.at));
        }
    }

    struct Fake {
        base: usize,
        bytes: Vec<u8>,
        broken: Vec<(usize, Vec<u8>)>,
        log: Vec<(usize, Vec<u8>)>,
    }

    impl Code for Fake {
        fn read(&self, at: usize, len: usize) -> Option<&[u8]> {
            self.bytes.get(at.checked_sub(self.base)?..)?.get(..len)
        }

        unsafe fn write(&mut self, at: usize, bytes: &[u8]) -> bool {
            self.log.push((at, bytes.to_vec()));
            if self.broken.contains(&(at, bytes.to_vec())) {
                return false;
            }
            let start = at - self.base;
            self.bytes[start..start + bytes.len()].copy_from_slice(bytes);
            true
        }
    }

    fn fake_plan() -> Vec<Write> {
        let write = |site, at, original: &[u8], value: &[u8]| Write {
            site,
            at,
            original: original.to_vec(),
            value: value.to_vec(),
        };
        vec![
            write(
                Site::TableStart,
                0x1003,
                &[0x10, 0x20, 0x30, 0x40],
                &[0x50, 0x60, 0x70, 0x80],
            ),
            write(
                Site::TableEnd,
                0x100b,
                &[0x11, 0x21, 0x31, 0x41],
                &[0x51, 0x61, 0x71, 0x81],
            ),
            write(
                Site::Bound,
                0x1013,
                &[0x80, 0x01, 0x00, 0x00],
                &[0xc0, 0x01, 0x00, 0x00],
            ),
            write(Site::LastSectionTest, 0x1019, &[0x05], &[0x06]),
        ]
    }

    fn fake(plan: &[Write], broken: Vec<(usize, Vec<u8>)>) -> Fake {
        let mut bytes = vec![0x90; 0x20];
        for write in plan {
            bytes[write.at - 0x1000..][..write.original.len()].copy_from_slice(&write.original);
        }
        Fake {
            base: 0x1000,
            bytes,
            broken,
            log: Vec::new(),
        }
    }

    #[test]
    fn a_site_whose_bytes_differ_from_the_decoded_ones_refuses_before_any_write() {
        let plan = fake_plan();
        let mut memory = fake(&plan, Vec::new());
        memory.bytes[0x16] = 0x01;
        let before = memory.bytes.clone();
        // SAFETY: the fake only writes its own vector.
        let refusal = unsafe { apply(&mut memory, &plan) }.unwrap_err();
        assert_eq!(
            refusal,
            Refusal::NotLocated {
                write: 2,
                found: Some(vec![0x80, 0x01, 0x00, 0x01])
            }
        );
        assert_eq!(memory.log, Vec::<(usize, Vec<u8>)>::new());
        assert_eq!(memory.bytes, before);
        assert_eq!(
            refusal.describe(&plan),
            "section table write 3 of 4 (loop bound at 0x1013) refused, the bytes there are 80 01 00 01, not the 80 01 00 00 the locator decoded, so nothing was written"
        );
    }

    #[test]
    fn a_failed_write_rolls_back_the_earlier_writes_in_reverse() {
        let plan = fake_plan();
        let mut memory = fake(&plan, vec![(0x1013, vec![0xc0, 0x01, 0x00, 0x00])]);
        let before = memory.bytes.clone();
        // SAFETY: the fake only writes its own vector.
        let refusal = unsafe { apply(&mut memory, &plan) }.unwrap_err();
        assert_eq!(
            refusal,
            Refusal::Failed {
                write: 2,
                rollback: Rollback::Done
            }
        );
        assert_eq!(
            memory.log,
            vec![
                (0x1003, vec![0x50, 0x60, 0x70, 0x80]),
                (0x100b, vec![0x51, 0x61, 0x71, 0x81]),
                (0x1013, vec![0xc0, 0x01, 0x00, 0x00]),
                (0x100b, vec![0x11, 0x21, 0x31, 0x41]),
                (0x1003, vec![0x10, 0x20, 0x30, 0x40]),
            ]
        );
        assert_eq!(memory.bytes, before);
        assert_eq!(
            refusal.describe(&plan),
            "section table write 3 of 4 (loop bound at 0x1013) failed, the writes before it were rolled back"
        );
    }

    #[test]
    fn a_failed_restore_stops_the_rollback_and_names_every_write_that_stays() {
        let plan = fake_plan();
        let mut memory = fake(
            &plan,
            vec![
                (0x1013, vec![0xc0, 0x01, 0x00, 0x00]),
                (0x100b, vec![0x11, 0x21, 0x31, 0x41]),
            ],
        );
        // SAFETY: the fake only writes its own vector.
        let refusal = unsafe { apply(&mut memory, &plan) }.unwrap_err();
        assert_eq!(
            refusal,
            Refusal::Failed {
                write: 2,
                rollback: Rollback::Stopped { at: 1 }
            }
        );
        assert_eq!(
            memory.log,
            vec![
                (0x1003, vec![0x50, 0x60, 0x70, 0x80]),
                (0x100b, vec![0x51, 0x61, 0x71, 0x81]),
                (0x1013, vec![0xc0, 0x01, 0x00, 0x00]),
                (0x100b, vec![0x11, 0x21, 0x31, 0x41]),
            ]
        );
        assert_eq!(memory.bytes[0x03..0x07], [0x50, 0x60, 0x70, 0x80]);
        assert_eq!(memory.bytes[0x0b..0x0f], [0x51, 0x61, 0x71, 0x81]);
        assert_eq!(memory.bytes[0x13..0x17], [0x80, 0x01, 0x00, 0x00]);
        assert_eq!(memory.bytes[0x19], 0x05);
        assert_eq!(
            refusal.describe(&plan),
            "section table write 3 of 4 (loop bound at 0x1013) failed and rollback stopped at write 2 of 4 (table end at 0x100b), so these writes stay: table start at 0x1003, table end at 0x100b"
        );
    }

    #[test]
    fn the_section_detour_forwards_the_renderers_arguments() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let sidebar = gpui::sidebar(&image, &PAGE_LABELS.map(|(_, _, icon)| icon)).unwrap();
            let forwarded = match sidebar.view {
                gpui::SectionView::Argument => SECTION_ARGUMENTS,
                gpui::SectionView::Captured => 3,
            };
            assert_eq!(
                arguments::forwards(&image, sidebar.render, forwarded),
                Ok(()),
                "{variable}"
            );
        }
    }

    static SEEN: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn native_nav(view: *mut u8, context: usize) {
        SEEN.store(
            ((unsafe { *view.add(0x61f) } as usize) << 32) | context,
            Ordering::Relaxed,
        );
    }

    #[test]
    fn arm64_sidebar_table_and_last_section_writes_reencode_cleanly() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let sidebar = gpui::sidebar(&image, &PAGE_LABELS.map(|(_, _, icon)| icon)).unwrap();
        assert_eq!(sidebar.entry, 0x40);
        assert_eq!(sidebar.table_end, sidebar.table + 0x180);
        assert_eq!(sidebar.native_starts, Vec::<usize>::new());
        assert!(!sidebar.table_reads.is_empty());
        assert!(!sidebar.bounds.is_empty());
        assert!(!sidebar.icon_sites.is_empty());
        let reloc = sidebar.table + 0x10_0000;
        let icon_table = reloc + 0x1c0;
        let plan = super::arm64_section_plan(&image, &sidebar, reloc, icon_table).unwrap();
        for read in &sidebar.table_reads {
            let site = read.start;
            let adrp_w = plan.iter().find(|w| w.at == site).unwrap();
            let add_w = plan.iter().find(|w| w.at == site + 4).unwrap();
            let Ins::Adrp { rd, page } =
                arm64::decode(u32::from_le_bytes(adrp_w.value.as_slice().try_into().unwrap()), site)
            else {
                panic!("expected adrp at {site:#x}");
            };
            let Ins::Add { rn, imm, .. } =
                arm64::decode(u32::from_le_bytes(add_w.value.as_slice().try_into().unwrap()), site + 4)
            else {
                panic!("expected add at {:#x}", site + 4);
            };
            assert_eq!(rn, rd);
            assert_eq!(page.wrapping_add(imm as usize), reloc);
        }
        let bound_writes: Vec<_> = plan.iter().filter(|w| matches!(w.site, super::Site::Bound)).collect();
        assert_eq!(bound_writes.len(), sidebar.bounds.len());
        for w in bound_writes {
            let orig = arm64::decode(u32::from_le_bytes(w.original.as_slice().try_into().unwrap()), w.at);
            let next = arm64::decode(u32::from_le_bytes(w.value.as_slice().try_into().unwrap()), w.at);
            match (orig, next) {
                (
                    Ins::Add {
                        rd: 31,
                        rn: r0,
                        imm: i0,
                        flags: true,
                    },
                    Ins::Add {
                        rd: 31,
                        rn: r1,
                        imm: i1,
                        flags: true,
                    },
                ) => {
                    assert_eq!(r0, r1);
                    assert_eq!((-i1) as usize, (-i0) as usize + sidebar.entry);
                }
                (
                    Ins::Add {
                        rd: d0,
                        rn: r0,
                        imm: i0,
                        flags: false,
                    },
                    Ins::Add {
                        rd: d1,
                        rn: r1,
                        imm: i1,
                        flags: false,
                    },
                ) => {
                    assert_eq!((d0, r0), (d1, r1));
                    assert_eq!(i1 as usize, i0 as usize + sidebar.entry);
                }
                (Ins::Mov { rd: d0, imm: i0 }, Ins::Mov { rd: d1, imm: i1 }) => {
                    assert_eq!(d0, d1);
                    assert_eq!(i1 as usize, i0 as usize + sidebar.entry);
                }
                other => panic!("unexpected arm64 bound rewrite at {:#x}: {other:?}", w.at),
            }
        }
        let tests: Vec<_> = plan
            .iter()
            .filter(|w| matches!(w.site, super::Site::LastSectionTest))
            .collect();
        assert!(!tests.is_empty());
        for w in tests {
            let Ins::Add {
                rd: 31,
                imm: orig_imm,
                flags: true,
                ..
            } = arm64::decode(u32::from_le_bytes(w.original.as_slice().try_into().unwrap()), w.at)
            else {
                panic!("expected orig cmp at {:#x}", w.at);
            };
            let Ins::Add {
                rd: 31,
                imm: next_imm,
                flags: true,
                ..
            } = arm64::decode(u32::from_le_bytes(w.value.as_slice().try_into().unwrap()), w.at)
            else {
                panic!("expected next cmp at {:#x}", w.at);
            };
            assert_eq!((-orig_imm, -next_imm), (5, 6));
        }
    }

    #[test]
    fn navigation_preserves_the_page_and_context() {
        NAV_TRAMP.store(native_nav as *const () as usize, Ordering::Relaxed);
        PAGE_AT.store(0x61f, Ordering::Relaxed);
        let mut view = [0; 0x620];
        for page in 0..=END_PAGE {
            view[0x61f] = page;
            eq_nav_detour(view.as_mut_ptr(), 0x1234);
            let native_page = if (FIRST_PAGE..END_PAGE).contains(&page) {
                24
            } else {
                page
            };
            assert_eq!(SEEN.load(Ordering::Relaxed), (usize::from(native_page) << 32) | 0x1234);
            assert_eq!(view[0x61f], page);
        }
    }

    #[cfg(target_arch = "x86_64")]
    extern "C" fn native_section(out: usize, view: *mut u8, a: usize, b: usize, c: usize, d: usize) -> usize {
        out ^ (unsafe { *view.add(0x61f) } as usize)
            ^ a.rotate_left(8)
            ^ b.rotate_left(16)
            ^ c.rotate_left(24)
            ^ d.rotate_left(32)
    }

    #[cfg(target_arch = "aarch64")]
    extern "C" fn native_section(view: *mut u8, a: usize, b: usize, c: usize, d: usize) -> usize {
        (unsafe { *view.add(0x61f) } as usize)
            ^ a.rotate_left(8)
            ^ b.rotate_left(16)
            ^ c.rotate_left(24)
            ^ d.rotate_left(32)
    }

    #[test]
    fn native_sections_receive_all_original_arguments() {
        SECTION_TRAMP.store(native_section as *const () as usize, Ordering::Relaxed);
        PAGE_AT.store(0x61f, Ordering::Relaxed);
        let mut view = [0; 0x620];
        view[0x61f] = 17;
        #[cfg(target_arch = "x86_64")]
        {
            let expected = native_section(0x1234, view.as_mut_ptr(), 3, 5, 7, 11);
            let result = unsafe { eq_section_detour(0x1234, view.as_mut_ptr(), 3, 5, 7, 11) };
            assert_eq!(result, expected);
        }
        #[cfg(target_arch = "aarch64")]
        {
            let expected = native_section(view.as_mut_ptr(), 3, 5, 7, 11);
            let result = unsafe { eq_section_detour(view.as_mut_ptr(), 3, 5, 7, 11) };
            assert_eq!(result, expected);
        }
        assert_eq!(view[0x61f], 17);
    }

    static NAMED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

    extern "C" fn native_write_str(formatter: usize, text: *const u8, len: usize) -> bool {
        let text = unsafe { std::slice::from_raw_parts(text, len) };
        *NAMED.lock().unwrap() = format!("{formatter:#x} {}", String::from_utf8_lossy(text));
        false
    }

    extern "C" fn native_page_name(page: *const u8, formatter: usize) -> bool {
        *NAMED.lock().unwrap() = format!("{formatter:#x} native {}", unsafe { *page });
        true
    }

    #[test]
    fn custom_pages_have_names() {
        WRITE_STR.store(native_write_str as *const () as usize, Ordering::Relaxed);
        PAGE_NAME_TRAMP.store(native_page_name as *const () as usize, Ordering::Relaxed);
        for page in 0..=END_PAGE {
            let failed = eq_page_name_detour(&page, 0x1234);
            let expected = if (FIRST_PAGE..END_PAGE).contains(&page) {
                let index = (page - FIRST_PAGE) as usize;
                let id = match PAGE_LABELS.get(index) {
                    Some(&(_, id, _)) => id,
                    None => tabs::plugin_page::tab_for_slot(index - PAGE_LABELS.len())
                        .map_or("KITTYCORD_PLUGIN_TAB", |tab| tab.debug_id),
                };
                (format!("0x1234 {id}"), false)
            } else {
                (format!("0x1234 native {page}"), true)
            };
            assert_eq!((NAMED.lock().unwrap().clone(), failed), expected);
        }
    }

    #[test]
    fn plugin_tabs_extend_the_section_page_list() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let mut table = SectionTable {
            reloc: 0,
            entry: 0x40,
            native_bytes: Vec::new(),
            native_ids: Vec::new(),
            eq_entry: [0; 8],
            page_ids: vec![0u8; TOTAL_PAGES].into_boxed_slice(),
            icon_table: 0,
        };
        sync_plugin_pages(&mut table);
        assert_eq!(table.eq_entry[7], CORE_PAGES);
        assert_eq!(&table.page_ids[..CORE_PAGES], &[31, 32, 33, 34, 35, 36, 37]);
        assert!(tabs::plugin_page::register("TestSectionTab", "invites", "Invites", "icons/Trophy.svg").is_ok());
        sync_plugin_pages(&mut table);
        assert_eq!(table.eq_entry[7], CORE_PAGES + 1);
        assert_eq!(table.page_ids[CORE_PAGES], FIRST_PAGE + PAGE_LABELS.len() as u8);
        let (label, debug_id, hash) = label_for(FIRST_PAGE + PAGE_LABELS.len() as u8).unwrap();
        assert_eq!((label, debug_id), ("Invites", "KITTYCORD_TAB_INVITES"));
        assert_eq!(hash, EQ_ID_HASH + PAGE_LABELS.len() as u64);
        tabs::plugin_page::unregister("TestSectionTab");
        sync_plugin_pages(&mut table);
        assert_eq!(table.eq_entry[7], CORE_PAGES);
        assert_eq!(
            label_for(FIRST_PAGE + PAGE_LABELS.len() as u8).map(|(label, _, _)| label),
            Some("Plugin")
        );
    }

    #[test]
    fn section_location_places_equicord_at_requested_slot() {
        let ids: Vec<String> = [
            "USER_SETTINGS_USER_SECTION",
            "BILLING",
            "USER_SETTINGS_EXPERIENCE_SECTION",
            "USER_SETTINGS_GAMES_AND_APPS_SECTION",
            "USER_SETTINGS_STAFF_ONLY_SECTION",
            "USER_SETTINGS_UTILITY_SECTION",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(section_index("top", &ids), 0);
        assert_eq!(section_index("belowGeneral", &ids), 1);
        assert_eq!(section_index("belowBilling", &ids), 2);
        assert_eq!(section_index("belowExperience", &ids), 3);
        assert_eq!(section_index("belowGames", &ids), 4);
        assert_eq!(section_index("bottom", &ids), 6);

        let entry = 0x40;
        let mut native = vec![0u8; entry * 6];
        for (i, slot) in native.chunks_exact_mut(entry).enumerate() {
            slot[0] = (i + 1) as u8;
        }
        let mut buf = vec![0u8; entry * 7];
        let mut table = SectionTable {
            reloc: buf.as_mut_ptr() as usize,
            entry,
            native_bytes: native,
            native_ids: ids,
            eq_entry: [0x99, 0, 0, 0, 0, 0, 0, 0],
            page_ids: vec![0u8; TOTAL_PAGES].into_boxed_slice(),
            icon_table: 0,
        };
        write_section_table(&mut table, "belowBilling");
        let order: Vec<u8> = buf.chunks_exact(entry).map(|slot| slot[0]).collect();
        assert_eq!(order, [1, 2, 0x99, 3, 4, 5, 6]);
        write_section_table(&mut table, "bottom");
        let order: Vec<u8> = buf.chunks_exact(entry).map(|slot| slot[0]).collect();
        assert_eq!(order, [1, 2, 3, 4, 5, 6, 0x99]);
    }
}
