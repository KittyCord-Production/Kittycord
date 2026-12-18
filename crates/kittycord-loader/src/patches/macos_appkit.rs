// Native macOS AppKit Objective-C runtime hooks (zero Phoenix binary offsets —
// survives every Discord update and needs zero macOS TCC/Accessibility prompts):
// - `-[NSApplication sendEvent:]`:
//     * `Cmd+Option+I` / `Ctrl+Shift+I` toggles Phoenix DevTools (`DevTools` plugin)
//     * Suppresses `F1` key events when `NoF1` is enabled
// - `-[NSDockTile setBadgeLabel:]`:
//     * Suppresses Dock unread badge when `NoSystemBadge` is enabled
// - `-[NSWindow setTitle:]`:
//     * Replaces the "Discord" window title prefix when `Title` is enabled

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::settings_model;
use crate::plugins::devtools;

type Id = *mut c_void;
type Sel = *mut c_void;
type Class = *mut c_void;
type Method = *mut c_void;
type Imp = *const c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Class;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn class_getInstanceMethod(cls: Class, name: Sel) -> Method;
    fn method_getImplementation(m: Method) -> Imp;
    fn method_setImplementation(m: Method, imp: Imp) -> Imp;
    fn objc_msgSend();
}

static ORIG_SEND_EVENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_BADGE: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_TITLE: AtomicUsize = AtomicUsize::new(0);

static SEL_TYPE: AtomicUsize = AtomicUsize::new(0);
static SEL_MODIFIERS: AtomicUsize = AtomicUsize::new(0);
static SEL_KEY_CODE: AtomicUsize = AtomicUsize::new(0);
static SEL_BUTTON_NUMBER: AtomicUsize = AtomicUsize::new(0);
static LAST_MIDDLE_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_MOUSE_DOWN_BUTTON: AtomicU8 = AtomicU8::new(0);
static LAST_RIGHT_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static SEL_UTF8_STRING: AtomicUsize = AtomicUsize::new(0);
static SEL_STRING_WITH_UTF8: AtomicUsize = AtomicUsize::new(0);
static SEL_SET_BG_COLOR: AtomicUsize = AtomicUsize::new(0);
static SEL_COLOR_WITH_SRGB: AtomicUsize = AtomicUsize::new(0);
static CLS_NSSTRING: AtomicUsize = AtomicUsize::new(0);
static CLS_NSCOLOR: AtomicUsize = AtomicUsize::new(0);

const NS_EVENT_TYPE_LEFT_MOUSE_DOWN: u64 = 1;
const NS_EVENT_TYPE_RIGHT_MOUSE_DOWN: u64 = 3;
const NS_EVENT_TYPE_KEY_DOWN: u64 = 10;
const NS_EVENT_TYPE_OTHER_MOUSE_DOWN: u64 = 25;
const NS_EVENT_TYPE_OTHER_MOUSE_UP: u64 = 26;
const MOD_SHIFT: u64 = 1 << 17;
const MOD_CTRL: u64 = 1 << 18;
const MOD_OPT: u64 = 1 << 19;
const MOD_CMD: u64 = 1 << 20;
const KEY_I: u16 = 34; // kVK_ANSI_I
const KEY_F1: u16 = 122; // kVK_F1

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Milliseconds elapsed since the last AppKit middle mouse button (`buttonNumber == 2`)
/// down/up event, or `u64::MAX` if no middle-click has been observed yet.
pub fn ms_since_middle_click() -> u64 {
    let last = LAST_MIDDLE_CLICK_MS.load(Ordering::Acquire);
    if last == 0 {
        return u64::MAX;
    }
    now_ms().saturating_sub(last)
}

/// Returns true if the most recent AppKit mouse-down event (within the last 400ms) was a right-click.
pub fn is_recent_right_click() -> bool {
    if LAST_MOUSE_DOWN_BUTTON.load(Ordering::Acquire) != 1 {
        return false;
    }
    let last = LAST_RIGHT_CLICK_MS.load(Ordering::Acquire);
    last != 0 && now_ms().saturating_sub(last) <= 400
}

pub fn is_recent_middle_click() -> bool {
    LAST_MOUSE_DOWN_BUTTON.load(Ordering::Acquire) == 2 && ms_since_middle_click() <= 400
}

#[inline]
unsafe fn msg_send_u64(obj: Id, sel: Sel) -> u64 {
    let f: unsafe extern "C" fn(Id, Sel) -> u64 = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg_send_u16(obj: Id, sel: Sel) -> u16 {
    let f: unsafe extern "C" fn(Id, Sel) -> u16 = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg_send_cstr(obj: Id, sel: Sel) -> *const c_char {
    let f: unsafe extern "C" fn(Id, Sel) -> *const c_char = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg_send_nsstring(cls: Id, sel: Sel, utf8: *const c_char) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, *const c_char) -> Id = std::mem::transmute(objc_msgSend as *const ());
    f(cls, sel, utf8)
}

#[inline]
unsafe fn msg_send_srgb_color(cls: Id, sel: Sel, r: f64, g: f64, b: f64, a: f64) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, f64, f64, f64, f64) -> Id = std::mem::transmute(objc_msgSend as *const ());
    f(cls, sel, r, g, b, a)
}

#[inline]
unsafe fn msg_send_void_id(obj: Id, sel: Sel, arg: Id) {
    let f: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, arg);
}

extern "C" fn send_event_detour(this: Id, sel: Sel, event: Id) {
    if !event.is_null() {
        let sel_type = SEL_TYPE.load(Ordering::Relaxed) as Sel;
        let sel_mods = SEL_MODIFIERS.load(Ordering::Relaxed) as Sel;
        let sel_code = SEL_KEY_CODE.load(Ordering::Relaxed) as Sel;
        // SAFETY: `event` is a live `NSEvent*` passed to `-[NSApplication sendEvent:]`.
        let ev_type = unsafe { msg_send_u64(event, sel_type) };
        if ev_type == NS_EVENT_TYPE_KEY_DOWN {
            let code = unsafe { msg_send_u16(event, sel_code) };
            let mods = unsafe { msg_send_u64(event, sel_mods) };
            if code == KEY_I {
                let cmd_opt = (mods & (MOD_CMD | MOD_OPT)) == (MOD_CMD | MOD_OPT);
                let ctrl_shift = (mods & (MOD_CTRL | MOD_SHIFT)) == (MOD_CTRL | MOD_SHIFT);
                if (cmd_opt || ctrl_shift) && devtools::toggle() {
                    return;
                }
            } else if code == KEY_F1 && settings_model::get_or("plugins.NoF1.enabled", false) {
                return;
            }
        } else if ev_type == NS_EVENT_TYPE_LEFT_MOUSE_DOWN {
            LAST_MOUSE_DOWN_BUTTON.store(0, Ordering::Release);
        } else if ev_type == NS_EVENT_TYPE_RIGHT_MOUSE_DOWN {
            LAST_MOUSE_DOWN_BUTTON.store(1, Ordering::Release);
            LAST_RIGHT_CLICK_MS.store(now_ms(), Ordering::Release);
        } else if ev_type == NS_EVENT_TYPE_OTHER_MOUSE_DOWN || ev_type == NS_EVENT_TYPE_OTHER_MOUSE_UP {
            if ev_type == NS_EVENT_TYPE_OTHER_MOUSE_DOWN {
                LAST_MOUSE_DOWN_BUTTON.store(2, Ordering::Release);
            }
            let sel_btn = SEL_BUTTON_NUMBER.load(Ordering::Relaxed) as Sel;
            if !sel_btn.is_null() && unsafe { msg_send_u64(event, sel_btn) } == 2 {
                LAST_MIDDLE_CLICK_MS.store(now_ms(), Ordering::Release);
            }
        }
    }
    let orig = ORIG_SEND_EVENT.load(Ordering::Acquire);
    if orig != 0 {
        let f: extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute(orig) };
        f(this, sel, event);
    }
}

extern "C" fn set_badge_label_detour(this: Id, sel: Sel, label: Id) {
    let effective = if settings_model::get_or("plugins.NoSystemBadge.enabled", false) {
        std::ptr::null_mut()
    } else {
        label
    };
    let orig = ORIG_SET_BADGE.load(Ordering::Acquire);
    if orig != 0 {
        let f: extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute(orig) };
        f(this, sel, effective);
    }
}

extern "C" fn set_title_detour(this: Id, sel: Sel, title: Id) {
    let mut effective = title;
    if !title.is_null() && settings_model::get_or("plugins.Title.enabled", false) {
        let prefix = settings_model::value("plugins.Title.title")
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Kittycord".to_owned());
        let sel_utf8 = SEL_UTF8_STRING.load(Ordering::Relaxed) as Sel;
        let sel_mk = SEL_STRING_WITH_UTF8.load(Ordering::Relaxed) as Sel;
        let ns_str_cls = CLS_NSSTRING.load(Ordering::Relaxed) as Id;
        // SAFETY: `title` is an `NSString*` passed to `-[NSWindow setTitle:]`.
        let raw = unsafe { msg_send_cstr(title, sel_utf8) };
        if !raw.is_null()
            && !ns_str_cls.is_null()
            && let Ok(cur) = unsafe { CStr::from_ptr(raw) }.to_str()
        {
            let replaced = if cur.starts_with(&prefix) {
                None
            } else if cur == "Discord" || cur == "Discord Development" {
                Some(prefix.clone())
            } else {
                Some(format!("{prefix} | {cur}"))
            };
            if let Some(next) = replaced
                && let Ok(cstr) = CString::new(next)
            {
                let ns = unsafe { msg_send_nsstring(ns_str_cls, sel_mk, cstr.as_ptr()) };
                if !ns.is_null() {
                    effective = ns;
                }
            }
        }
    }
    let orig = ORIG_SET_TITLE.load(Ordering::Acquire);
    if orig != 0 {
        let f: extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute(orig) };
        f(this, sel, effective);
    }
    // Harmonize native macOS NSWindow chrome background with the active Equicord theme, if any.
    if !this.is_null()
        && let Some([r, g, b]) = crate::api::styles::active_palette().bg_rgb
    {
        let color_cls = CLS_NSCOLOR.load(Ordering::Relaxed) as Id;
        let sel_srgb = SEL_COLOR_WITH_SRGB.load(Ordering::Relaxed) as Sel;
        let sel_set_bg = SEL_SET_BG_COLOR.load(Ordering::Relaxed) as Sel;
        if !color_cls.is_null() && !sel_srgb.is_null() && !sel_set_bg.is_null() {
            // SAFETY: `this` is a live `NSWindow*` and `color_cls` is `NSColor`.
            let color =
                unsafe { msg_send_srgb_color(color_cls, sel_srgb, f64::from(r), f64::from(g), f64::from(b), 1.0) };
            if !color.is_null() {
                unsafe { msg_send_void_id(this, sel_set_bg, color) };
            }
        }
    }
}

unsafe fn swizzle(class_name: &[u8], sel_name: &[u8], replacement: Imp, orig_slot: &AtomicUsize) -> bool {
    let cls = objc_getClass(class_name.as_ptr().cast());
    if cls.is_null() {
        return false;
    }
    let sel = sel_registerName(sel_name.as_ptr().cast());
    if sel.is_null() {
        return false;
    }
    let method = class_getInstanceMethod(cls, sel);
    if method.is_null() {
        return false;
    }
    let orig = method_getImplementation(method);
    if orig.is_null() {
        return false;
    }
    orig_slot.store(orig as usize, Ordering::Release);
    method_setImplementation(method, replacement);
    true
}

pub fn install() -> String {
    // SAFETY: standard libobjc runtime class/selector lookups and atomic IMP swaps.
    unsafe {
        SEL_TYPE.store(sel_registerName(c"type".as_ptr()) as usize, Ordering::Relaxed);
        SEL_MODIFIERS.store(sel_registerName(c"modifierFlags".as_ptr()) as usize, Ordering::Relaxed);
        SEL_KEY_CODE.store(sel_registerName(c"keyCode".as_ptr()) as usize, Ordering::Relaxed);
        SEL_BUTTON_NUMBER.store(sel_registerName(c"buttonNumber".as_ptr()) as usize, Ordering::Relaxed);
        SEL_UTF8_STRING.store(sel_registerName(c"UTF8String".as_ptr()) as usize, Ordering::Relaxed);
        SEL_STRING_WITH_UTF8.store(
            sel_registerName(c"stringWithUTF8String:".as_ptr()) as usize,
            Ordering::Relaxed,
        );
        SEL_SET_BG_COLOR.store(
            sel_registerName(c"setBackgroundColor:".as_ptr()) as usize,
            Ordering::Relaxed,
        );
        SEL_COLOR_WITH_SRGB.store(
            sel_registerName(c"colorWithSRGBRed:green:blue:alpha:".as_ptr()) as usize,
            Ordering::Relaxed,
        );
        CLS_NSSTRING.store(objc_getClass(c"NSString".as_ptr()) as usize, Ordering::Relaxed);
        CLS_NSCOLOR.store(objc_getClass(c"NSColor".as_ptr()) as usize, Ordering::Relaxed);

        let ev = swizzle(
            b"NSApplication\0",
            b"sendEvent:\0",
            send_event_detour as *const c_void,
            &ORIG_SEND_EVENT,
        );
        let badge = swizzle(
            b"NSDockTile\0",
            b"setBadgeLabel:\0",
            set_badge_label_detour as *const c_void,
            &ORIG_SET_BADGE,
        );
        let title = swizzle(
            b"NSWindow\0",
            b"setTitle:\0",
            set_title_detour as *const c_void,
            &ORIG_SET_TITLE,
        );
        format!(
            "macos_appkit: sendEvent={} (DevTools hotkey + NoF1 + MiddleClickTweaks), dockBadge={} (NoSystemBadge), windowTitle={} (Title)",
            ev, badge, title
        )
    }
}
