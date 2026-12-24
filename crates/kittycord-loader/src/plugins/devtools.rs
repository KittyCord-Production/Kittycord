// Discord staff-gates devtools. On Windows, Ctrl+Shift+I flips the real devtools
// flag (bit 0 of byte 5 of the settings record) so its own close and pop-out
// controls keep working. On macOS ARM64, we hook the devtools readiness gate so
// Phoenix's own DevTools UI, pop-out, and shortcuts work when enabled, and hook
// the settings getter so `toggle()` flips the same bit cleanly.

#![cfg_attr(all(target_os = "macos", target_arch = "x86_64"), allow(dead_code, unused_imports))]
#[cfg(windows)]
use std::ffi::OsStr;
use std::ffi::c_void;
#[cfg(any(windows, target_arch = "aarch64"))]
use std::ops::ControlFlow;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
use iced_x86::{Code, Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use crate::plugins::{Dev, Plugin};
#[cfg(any(windows, target_arch = "aarch64"))]
use crate::utils::flow::{self, Test, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
#[cfg(windows)]
use crate::utils::image::{Survivors, choose};
#[cfg(any(windows, target_arch = "aarch64"))]
use crate::utils::ops::{Cond, Op, Target};

pub static PLUGIN: Plugin = define_plugin! {
    name: "DevTools",
    description: "Unlock and toggle Phoenix's developer tools.",
    authors: &[Dev { name: "thororen", id: 848339671629299742 }],
    tags: &["Developers"],
    enabled_by_default: true,
    restart_needed: true,
    #[cfg(windows)]
    toolbox_actions: &[crate::plugins::ToolboxAction { label: "Toggle DevTools", run: || { toggle(); } }],
};

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    fn GetCurrentProcessId() -> u32;
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(wnd: *mut c_void, pid: *mut u32) -> u32;
}

static PENDING: AtomicBool = AtomicBool::new(false);
static BITS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static RESOLVE: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "aarch64")]
static READY_TRAMP: AtomicUsize = AtomicUsize::new(0);

/// Request Phoenix's devtools open/closed bit to flip on the next getter read.
pub fn toggle() -> bool {
    if !PLUGIN.enabled() {
        return false;
    }
    PENDING.store(true, Ordering::Relaxed);
    true
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn string_refs(image: &Image, label: &[u8]) -> Vec<usize> {
    image
        .find(label)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect()
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn decode(image: &Image, at: usize, len: usize) -> Option<Decoder<'_>> {
    Some(Decoder::with_ip(
        64,
        image.read(at, len)?,
        at as u64,
        DecoderOptions::NONE,
    ))
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn unique(mut gates: Vec<(usize, usize)>, name: &str) -> Result<(usize, usize), String> {
    gates.sort_unstable();
    gates.dedup();
    match gates.as_slice() {
        [gate] => Ok(*gate),
        _ => Err(format!("{name}: {} candidates", gates.len())),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn locate_header_menu(image: &Image) -> Result<(usize, usize), String> {
    let popouts = string_refs(image, b"devtools-popout");
    let actions = string_refs(image, b"DESKTOP_DEVTOOLS_ACTIONS");
    let anchors = string_refs(image, b"DESKTOP_DEVTOOLS_THROTTLED");
    choose(anchors, Survivors::One, |at| {
        let (start, end) = image.function_bounds(at).ok_or("header render bounds missing")?;
        let last_popout = popouts
            .iter()
            .copied()
            .filter(|&site| (at..end).contains(&site))
            .max()
            .ok_or("header popout missing")?;
        if !actions.iter().any(|&site| (at..last_popout).contains(&site)) {
            return Err("header action menu missing".into());
        }
        let code = decode(image, start, end - start)
            .map(|code| code.into_iter().collect::<Vec<_>>())
            .ok_or("header render unmapped")?;
        let gates = code
            .windows(3)
            .filter_map(|part| {
                let [first, second, branch] = part else { return None };
                // Some builds spill a register to the frame between the test and the branch.
                let spill = second.mnemonic() == Mnemonic::Mov
                    && second.op0_kind() == OpKind::Memory
                    && second.memory_base() == Register::RBP;
                let test = if spill { first } else { second };
                let branch_at = branch.ip() as usize;
                if test.mnemonic() != Mnemonic::Test
                    || test.op0_kind() != OpKind::Register
                    || test.op0_register() != test.op1_register()
                    || test.op0_register().size() != 1
                    || !matches!(branch.code(), Code::Je_rel8_64 | Code::Je_rel32_64)
                    || !(at.saturating_sub(0x100)..at).contains(&branch_at)
                {
                    return None;
                }
                let skip = branch.near_branch_target() as usize;
                if !(branch_at..last_popout).contains(&skip) {
                    return None;
                }
                // A hidden button skips the entire native popout construction.
                let skips_menu = decode(image, skip, (last_popout - skip).min(0x60))?
                    .into_iter()
                    .take(8)
                    .any(|ins| {
                        ins.mnemonic() == Mnemonic::Jmp
                            && ins.op0_kind() == OpKind::NearBranch64
                            && (last_popout..end).contains(&(ins.near_branch_target() as usize))
                    });
                skips_menu.then_some((branch_at, branch.len()))
            })
            .collect();
        unique(gates, "native DevTools visibility branch")
    })
    .named("devtools: native header menu")
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn locate_menu_selection(image: &Image, readiness: usize) -> Result<(usize, usize), String> {
    // The menu's tab action uses the same readiness check as the dock renderer.
    let sidebar = b"discord_desktop_devtools::ui::devtools::sidebar::DevToolsSidebar";
    let gates = string_refs(image, sidebar)
        .into_iter()
        .flat_map(|at| {
            let Some((start, _)) = image.function_bounds(at) else {
                return Vec::new();
            };
            image
                .calls_in(start, at)
                .into_iter()
                .filter(|&(_, target)| target == readiness)
                .filter_map(|(call, _)| {
                    let mut code = decode(image, call, 0x20)?.into_iter();
                    code.next()?;
                    let (test, branch) = (code.next()?, code.next()?);
                    (test.mnemonic() == Mnemonic::Test
                        && test.op0_register() == Register::AL
                        && test.op1_register() == Register::AL
                        && matches!(branch.code(), Code::Je_rel8_64 | Code::Je_rel32_64)
                        && branch.near_branch_target() as usize > at)
                        .then_some((branch.ip() as usize, branch.len()))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    unique(gates, "native DevTools tab selection branch")
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn enable_header_menu(image: &Image, readiness: usize) -> Result<(), String> {
    let button = locate_header_menu(image)?;
    let selection = locate_menu_selection(image, readiness)?;
    for (at, len) in [selection, button] {
        // SAFETY: both branches skip only the native menu UI or its tab navigation.
        if !unsafe { crate::utils::sys::write_code(at, &[0x90; 6][..len]) } {
            return Err("native title bar branch could not be written".into());
        }
    }
    Ok(())
}

extern "C" fn bitfield_detour(settings: *mut c_void) -> u64 {
    let orig: extern "C" fn(*mut c_void) -> u64 = unsafe { std::mem::transmute(BITS_TRAMP.load(Ordering::Acquire)) };
    if PENDING.swap(false, Ordering::Relaxed) {
        let resolve_addr = RESOLVE.load(Ordering::Relaxed);
        if resolve_addr != 0 {
            let resolve: extern "C" fn(*mut c_void) -> *mut u8 = unsafe { std::mem::transmute(resolve_addr) };
            let mut record = resolve(settings);
            let mut cached_ret = None;
            if record.is_null() {
                cached_ret = Some(orig(settings));
                record = resolve(settings);
            }
            if !record.is_null() {
                // SAFETY: byte 5 of the settings record holds the devtools flag in bit 0;
                // the resolver returned a valid record, so the field is mapped.
                unsafe { *record.add(5) ^= 1 };
            } else {
                PENDING.store(true, Ordering::Relaxed);
                if let Some(ret) = cached_ret {
                    return ret;
                }
            }
        }
    }
    orig(settings)
}

#[cfg(target_arch = "aarch64")]
extern "C" fn readiness_detour(a0: usize, a1: usize) -> u8 {
    if PLUGIN.enabled() {
        return 1;
    }
    let orig: extern "C" fn(usize, usize) -> u8 = unsafe { std::mem::transmute(READY_TRAMP.load(Ordering::Acquire)) };
    orig(a0, a1)
}

#[cfg(windows)]
fn foreground_is_ours() -> bool {
    let mut pid = 0u32;
    // SAFETY: GetForegroundWindow may return null; GetWindowThreadProcessId tolerates it.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId()
    }
}

#[cfg(any(windows, target_arch = "aarch64"))]
fn readiness_gates(image: &Image, start: usize, end: usize, getter: usize) -> Vec<(usize, usize)> {
    let mut gates = Vec::new();
    let mut gate = None;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(target) = insn.op {
            if let (Some(found), Target::Direct(callee)) = (gate.take(), target)
                && callee == getter
            {
                gates.push(found);
            }
        } else if let Some(Test {
            lhs: Value::Returned(Some(readiness)),
            rhs,
            and,
            cond: Cond::Equal,
            ..
        }) = state.test(insn)
            && matches!((rhs, and), (Value::Constant(0), false) | (Value::Constant(1), true))
        {
            gate = Some((insn.at, readiness));
        }
        ControlFlow::Continue(())
    });
    gates
}

#[cfg(any(windows, target_arch = "aarch64"))]
fn record_resolver(image: &Image, getter: usize, end: usize) -> Option<usize> {
    flow::walk(image, getter, end, |insn, state| match state.test(insn) {
        Some(Test {
            lhs: Value::Returned(Some(resolver)),
            rhs: Value::Constant(0),
            and: false,
            ..
        }) => ControlFlow::Break(resolver),
        _ => ControlFlow::Continue(()),
    })
}

// (render-gate je, bitfield getter, popout jne sites, record resolver)
#[cfg(windows)]
struct DevToolsSites {
    render_je: usize,
    getter: usize,
    popout: Vec<usize>,
    resolver: Option<usize>,
    readiness: usize,
}

#[cfg(windows)]
fn locate(image: &Image) -> Result<DevToolsSites, String> {
    let refs: Vec<usize> = image
        .find(b"DISCORD_DESKTOP_DEVTOOLS_OPEN")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [lea] = refs.as_slice() else {
        return Err(format!("devtools: bitfield getter not unique ({} refs)", refs.len()));
    };
    let Some((getter, getter_end)) = image.function_bounds(*lea) else {
        return Err(format!("devtools: no function around {lea:#x}"));
    };
    // Render gate: call readiness; test al,al; je; ...; call getter.
    let (je, readiness, (start, end)) = image
        .choose_in_file(&[b"ui/devtools.rs"], 17, Survivors::One, |(start, end)| {
            let mut chain = Vec::new();
            for (_, render) in image.calls_in(start, end) {
                let Some((from, to)) = image.function_bounds(render).filter(|&(from, _)| from == render) else {
                    continue;
                };
                chain.extend(readiness_gates(image, from, to, getter));
            }
            chain.sort_unstable();
            chain.dedup();
            match chain[..] {
                [(je, readiness)] => Ok((je, readiness, (start, end))),
                _ => Err(format!("render gate not unique ({} matches)", chain.len())),
            }
        })
        .named("devtools: popout fn")?;

    let mut popout = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Some(Test {
            lhs: Value::Returned(Some(callee)),
            rhs: Value::Constant(0),
            and: false,
            size: 1,
            cond: Cond::NotEqual,
        }) = state.test(insn)
            && callee == readiness
        {
            popout.push(insn.at);
        }
        ControlFlow::Continue(())
    });
    let resolver = record_resolver(image, getter, getter_end);
    Ok(DevToolsSites {
        render_je: je,
        getter,
        popout,
        resolver,
        readiness,
    })
}

// ARM64: (readiness fn, bitfield getter, record resolver).
// Anchored by the unique `"DISCORD_DESKTOP_DEVTOOLS_OPEN"` string ref inside the
// bitfield getter.
#[cfg(target_arch = "aarch64")]
fn locate_arm64(image: &Image) -> Result<(usize, usize, usize), String> {
    let refs: Vec<usize> = image
        .find(b"DISCORD_DESKTOP_DEVTOOLS_OPEN")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [lea] = refs.as_slice() else {
        return Err(format!("devtools: bitfield getter not unique ({} refs)", refs.len()));
    };
    let Some((getter, getter_end)) = image.function_bounds(*lea) else {
        return Err(format!("devtools: no function around {lea:#x}"));
    };

    let resolver = record_resolver(image, getter, getter_end)
        .ok_or_else(|| format!("devtools: record resolver not found in getter {getter:#x}"))?;

    let mut readiness_hits = Vec::new();
    for call_site in image.call_refs(getter) {
        let Some((from, to)) = image.function_bounds(call_site) else {
            continue;
        };
        readiness_hits.extend(
            readiness_gates(image, from, to, getter)
                .into_iter()
                .map(|(_, readiness)| readiness),
        );
    }
    readiness_hits.sort_unstable();
    readiness_hits.dedup();
    let [readiness] = readiness_hits.as_slice() else {
        return Err(format!(
            "devtools: readiness gate not unique ({} matches)",
            readiness_hits.len()
        ));
    };

    Ok((*readiness, getter, resolver))
}

#[cfg(windows)]
pub fn enable(image: &Image) -> String {
    let name: Vec<u16> = OsStr::new("DISCORD_DESKTOP_DEVTOOLS_OPEN")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let one: Vec<u16> = OsStr::new("1").encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: two null-terminated UTF-16 strings.
    unsafe { SetEnvironmentVariableW(name.as_ptr(), one.as_ptr()) };

    let DevToolsSites {
        render_je,
        getter,
        popout,
        resolver,
        readiness,
    } = match locate(image) {
        Ok(found) => found,
        Err(error) => return error,
    };

    let mut status = String::from("devtools: Ctrl+Shift+I toggles devtools");

    let code = image.read(render_je, 2).unwrap_or_default();
    if Decoder::with_ip(64, code, render_je as u64, DecoderOptions::NONE)
        .decode()
        .code()
        == Code::Je_rel8_64
    {
        // SAFETY: replacing the readiness je rel8 with two NOPs in the image's code.
        if !unsafe { image.write(render_je, &[0x90, 0x90]) } {
            status.push_str("; render je could not be written");
        }
    } else {
        status.push_str("; render je guard mismatch, left unpatched");
    }

    // Popout teardown branch: the readiness `jne` skips the window close when the
    // staff gate passes. Flip it to jmp.
    match popout.as_slice() {
        [jne] => {
            let jne = *jne;
            let code = image.read(jne, 2).unwrap_or_default();
            if Decoder::with_ip(64, code, jne as u64, DecoderOptions::NONE)
                .decode()
                .code()
                == Code::Jne_rel8_64
            {
                // SAFETY: flipping the jne opcode to jmp (rel8 unchanged) in the image's code.
                if !unsafe { image.write(jne, &[0xEB]) } {
                    status.push_str("; popout jne could not be written");
                }
            } else {
                status.push_str("; popout jne guard mismatch, left unpatched");
            }
        }
        [] => status.push_str("; popout jne site not found, left unpatched"),
        many => status.push_str(&format!(
            "; popout jne ambiguous ({} sites), left unpatched",
            many.len()
        )),
    }

    let Some(resolver) = resolver else {
        return format!("{status}; record resolver not found, getter left unhooked");
    };
    RESOLVE.store(resolver, Ordering::Relaxed);

    // SAFETY: a wrapper over the settings getter; the detour matches its ABI.
    if let Err(err) = unsafe { Hook::install(getter, bitfield_detour as *const () as usize, &BITS_TRAMP) } {
        return format!("{status}; getter hook failed: {err}");
    }

    std::thread::spawn(|| {
        let down = |k| unsafe { GetAsyncKeyState(k) as u16 & 0x8000 != 0 };
        let mut prev = false;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let i = down(0x49);
            if i && !prev && down(0x11) && down(0x10) && foreground_is_ours() && PLUGIN.enabled() {
                PENDING.store(true, Ordering::Relaxed);
            }
            prev = i;
        }
    });

    #[cfg(target_arch = "x86_64")]
    match enable_header_menu(image, readiness) {
        Ok(()) => status.push_str("; native header menu ready"),
        Err(error) => status.push_str(&format!("; header menu unavailable: {error}")),
    }
    status
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn enable(image: &Image) -> String {
    let (readiness, getter, resolver) = match locate_arm64(image) {
        Ok(found) => found,
        Err(error) => return error,
    };

    RESOLVE.store(resolver, Ordering::Relaxed);

    // SAFETY: `readiness` takes two pointer args and returns bool in w0.
    let ready_res = unsafe { Hook::install(readiness, readiness_detour as *const () as usize, &READY_TRAMP) };
    // SAFETY: `getter` takes the settings pointer in x0 and returns packed bitfield in x0.
    let getter_res = unsafe { Hook::install(getter, bitfield_detour as *const () as usize, &BITS_TRAMP) };

    match (ready_res, getter_res) {
        (Ok(_), Ok(_)) => format!(
            "devtools: ARM64 gate unlocked (readiness={:#x}, getter={:#x}, resolver={:#x})",
            readiness - image.base,
            getter - image.base,
            resolver - image.base,
        ),
        (r, g) => format!(
            "devtools: ARM64 hook failed (readiness={:?}, getter={:?})",
            r.err(),
            g.err()
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::image::testing::load;
    #[cfg(windows)]
    use crate::utils::pins::Pins;

    #[cfg(windows)]
    #[test]
    fn locates_the_devtools_sites() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_PE") else {
            return;
        };
        let super::DevToolsSites {
            render_je,
            getter,
            popout,
            resolver,
            readiness,
        } = super::locate(&image).unwrap();
        let mut pins = Pins::open(&image, "devtools");
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            pins.address("header_button", super::locate_header_menu(&image).unwrap().0);
            pins.address(
                "header_selection",
                super::locate_menu_selection(&image, readiness).unwrap().0,
            );
        }
        pins.address("render_branch", render_je);
        pins.address("getter", getter);
        pins.addresses("popout", popout);
        pins.address("resolver", resolver.expect("the resolver is found"));
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn locates_the_devtools_sites_macho() {
        let Some((_memory, image)) = load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let (readiness, getter, resolver) = super::locate_arm64(&image).unwrap();
        assert!(readiness > image.base);
        assert!(getter > image.base);
        assert!(resolver > image.base);
        assert_ne!(readiness, getter);
        assert_ne!(resolver, getter);
    }
}
