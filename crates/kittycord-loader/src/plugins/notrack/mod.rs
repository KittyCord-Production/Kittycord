// Drops DNS lookups for Discord's dedicated telemetry hosts (Sentry, metrics)
// before a socket opens. Only dedicated analytics subdomains, never the shared API host.
// Phoenix resolves hosts through the platform getaddrinfo: ws2_32 on Windows, libc on Linux.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::api::settings_model::{self, ANALYTICS, Choices, Literal, Setting};
use crate::plugins::{Dev, Plugin};
use crate::utils::hook::Hook;

pub mod events;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
}

#[cfg(not(windows))]
#[link(name = "dl")]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[cfg(windows)]
const HOST_NOT_FOUND: c_int = 11001;
#[cfg(target_os = "macos")]
const HOST_NOT_FOUND: c_int = 8;
#[cfg(all(not(windows), not(target_os = "macos")))]
const HOST_NOT_FOUND: c_int = -2;

#[cfg(target_os = "macos")]
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
#[cfg(all(not(windows), not(target_os = "macos")))]
const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();

const BADGES: &str = "plugins.NoTrack.allowBadgeTracking";

static GAI_TRAMP: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static GAIW_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[cfg_attr(not(windows), allow(dead_code))]
pub static PLUGIN: Plugin = define_plugin! {
    name: "NoTrack",
    description: "Block Discord's analytics and Sentry crash reporting.",
    authors: &[
        Dev { name: "Cynosphere", id: 150745989836308480 },
        Dev { name: "V", id: 343383572805058560 },
        Dev { name: "Nuckyz", id: 235834946571337729 },
        Dev { name: "arrow", id: 958158495302176778 },
        Dev { name: "Cramber", id: 342564015974907914 },
    ],
    required: true,
    tags: &["Privacy"],
    settings: &[
        Setting {
            key: ANALYTICS.key,
            label: ANALYTICS.label,
            description: "",
            default: Literal::Bool(ANALYTICS.default),
            choices: Choices::Free,
            restart_needed: false,
            hidden: false,
            requires: None,
        },
        Setting {
            key: BADGES,
            label: "Allow Badge Tracking",
            description: "Still send the events badges need, like hours played and hours streamed",
            default: Literal::Bool(true),
            choices: Choices::Free,
            restart_needed: false,
            hidden: false,
            requires: Some(ANALYTICS.key),
        },
    ],
};

fn is_analytics_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let under = |root: &str| host == root || host.ends_with(&[".", root].concat());
    under("sentry.io") || under("vibeyard.tools") || host == "science.discord.com"
}

extern "C" fn getaddrinfo_detour(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    result: *mut *mut c_void,
) -> c_int {
    if !node.is_null() && settings_model::get(ANALYTICS.key) {
        // SAFETY: getaddrinfo's node name is a NUL-terminated C string when non-null.
        let host = unsafe { CStr::from_ptr(node) }.to_string_lossy();
        if is_analytics_host(&host) {
            if !result.is_null() {
                // SAFETY: the result is a valid out pointer per the getaddrinfo contract.
                unsafe { *result = std::ptr::null_mut() };
            }
            return HOST_NOT_FOUND;
        }
    }
    let orig: extern "C" fn(*const c_char, *const c_char, *const c_void, *mut *mut c_void) -> c_int =
        unsafe { std::mem::transmute(GAI_TRAMP.load(Ordering::Acquire)) };
    orig(node, service, hints, result)
}

#[cfg(windows)]
extern "C" fn getaddrinfow_detour(
    node: *const u16,
    service: *const u16,
    hints: *const c_void,
    result: *mut *mut c_void,
) -> c_int {
    if !node.is_null() && settings_model::get(ANALYTICS.key) {
        let mut len = 0usize;
        // SAFETY: a NUL-terminated wide string per the GetAddrInfoW contract.
        while unsafe { *node.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: len counts the code units up to the terminator.
        let host = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(node, len) });
        if is_analytics_host(&host) {
            if !result.is_null() {
                // SAFETY: ppResult is a valid out pointer per the GetAddrInfoW contract.
                unsafe { *result = std::ptr::null_mut() };
            }
            return HOST_NOT_FOUND;
        }
    }
    let orig: extern "C" fn(*const u16, *const u16, *const c_void, *mut *mut c_void) -> c_int =
        unsafe { std::mem::transmute(GAIW_TRAMP.load(Ordering::Acquire)) };
    orig(node, service, hints, result)
}

pub fn install() -> String {
    #[cfg(windows)]
    let hooks = [
        (c"getaddrinfo", getaddrinfo_detour as *const () as usize, &GAI_TRAMP),
        (c"GetAddrInfoW", getaddrinfow_detour as *const () as usize, &GAIW_TRAMP),
    ];
    #[cfg(not(windows))]
    let hooks = [(c"getaddrinfo", getaddrinfo_detour as *const () as usize, &GAI_TRAMP)];
    #[cfg(windows)]
    let module = {
        let name: Vec<u16> = "ws2_32.dll".encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a null-terminated module name; the host loads ws2_32 for its sockets.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        if module.is_null() {
            return "notrack: ws2_32 not loaded".to_owned();
        }
        module
    };

    let mut hooked = Vec::new();
    for (i, (name, detour, slot)) in hooks.into_iter().enumerate() {
        // SAFETY: GetProcAddress for a known ws2_32 export.
        #[cfg(windows)]
        let target = unsafe { GetProcAddress(module, name.as_ptr().cast()) } as usize;
        // SAFETY: dlsym with RTLD_DEFAULT for a known libc export.
        #[cfg(not(windows))]
        let target = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) } as usize;
        let name = name.to_string_lossy();
        if target == 0 {
            if i == 0 {
                return format!("notrack: {name} not found");
            }
            continue;
        }
        // SAFETY: the resolver export has a relocatable prologue; the detour matches its ABI.
        match unsafe { Hook::install(target, detour, slot) } {
            Ok(_) => hooked.push(name),
            Err(err) if i == 0 => return format!("notrack: {name} hook failed: {err}"),
            Err(err) => crate::log(&format!("notrack: {name} hook failed: {err}")),
        }
    }
    format!("notrack: telemetry DNS block installed ({})", hooked.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dedicated_analytics_hosts_are_blocked() {
        for host in [
            "sentry.io",
            "o123.ingest.sentry.io",
            "VIBEYARD.TOOLS.",
            "science.discord.com",
        ] {
            assert!(is_analytics_host(host));
        }
        for host in [
            "discord.com",
            "gateway.discord.gg",
            "notsentry.io",
            "sentry.io.example.org",
        ] {
            assert!(!is_analytics_host(host));
        }
    }
}
