// Every typing indicator Phoenix sends starts in one function, which returns
// nothing. Returning early is the same exit its throttle takes. See docs/re/typing.md.

#[cfg(all(windows, target_arch = "x86_64"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use serde_json::Value;

use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const BLOCK_ALL: u8 = 1;
const CHECK_CHANNEL: u8 = 2;
static POLICY: AtomicU8 = AtomicU8::new(0);
#[cfg(all(windows, target_arch = "x86_64"))]
static SCOPED_BLOCK_LOGGED: AtomicBool = AtomicBool::new(false);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);

type Entry = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize);

extern "C-unwind" fn detour(handle: usize, arg1: usize, channel: usize, arg3: usize, arg4: usize, arg5: usize) {
    let policy = POLICY.load(Ordering::Relaxed);
    if policy == BLOCK_ALL {
        return;
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if policy == CHECK_CHANNEL {
        use crate::api::gateway::{self, Verdict};

        // The Win64 typing entry takes the channel snowflake as its third argument.
        // Check the policy here before Phoenix can send through any transport.
        let data = serde_json::json!({ "channel_id": channel.to_string() });
        let allowed = matches!(
            gateway::local("equicord:typing-before", data.to_string()),
            Some(Verdict::Replace(decision))
                if serde_json::from_str::<Value>(&decision).is_ok_and(|value| value["allow"] == true)
        );
        if !allowed {
            if !SCOPED_BLOCK_LOGGED.swap(true, Ordering::Relaxed) {
                crate::log("typing: blocked an outgoing indicator by channel policy");
            }
            return;
        }
    }
    // SAFETY: set before the entry is patched.
    let original: Entry = unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    original(handle, arg1, channel, arg3, arg4, arg5);
}

const ARGUMENTS: usize = 6;

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    NotUnique(usize),
    NoFunction(usize),
    Arguments(arguments::Refusal),
}

impl Refusal {
    fn describe(&self) -> String {
        match self {
            Refusal::NotUnique(found) => format!("typing: entry not unique ({found} matches)"),
            Refusal::NoFunction(site) => format!("typing: no function around {site:#x}"),
            Refusal::Arguments(refusal) => refusal.describe("typing: entry"),
        }
    }
}

fn locate(image: &Image) -> Result<(usize, usize), Refusal> {
    let mut found = image
        .column_refs(b"ops/typing.rs", 14)
        .into_iter()
        .map(|site| image.function_bounds(site).ok_or(Refusal::NoFunction(site)))
        .collect::<Result<Vec<_>, _>>()?;
    found.sort_unstable();
    found.dedup();
    let [bounds] = found[..] else {
        return Err(Refusal::NotUnique(found.len()));
    };
    Ok(bounds)
}

fn entry(image: &Image) -> Result<usize, Refusal> {
    let (start, _) = locate(image)?;
    arguments::forwards(image, start, ARGUMENTS).map_err(Refusal::Arguments)?;
    Ok(start)
}

pub fn install(image: &Image) -> String {
    let target = match entry(image) {
        Ok(target) => target,
        Err(refusal) => return refusal.describe(),
    };
    // SAFETY: target starts the function that spawns the ops/typing.rs column 14 task,
    // and the detour forwards every argument it takes.
    match unsafe { Hook::install(target, detour as *const () as usize, &TRAMPOLINE) } {
        Ok(_) => {
            natives::register("setSilentTyping", |args| {
                let enabled = args[0].as_bool().ok_or("expected a boolean")?;
                let policy = if enabled {
                    BLOCK_ALL
                } else if args[1].as_bool() == Some(true) {
                    CHECK_CHANNEL
                } else {
                    0
                };
                POLICY.store(policy, Ordering::Relaxed);
                Ok(Value::Null)
            });
            format!("typing: hooked at {target:#x}")
        }
        Err(err) => format!("typing: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::arguments;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_the_entry() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (start, _) = super::locate(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal:?}"));
            Pins::open(&image, "typing").address("entry", start);
        }
    }

    #[test]
    fn the_entry_reads_six_arguments() {
        for (variable, expected) in [("KITTYCORD_TEST_PE", 6), ("KITTYCORD_TEST_MACHO", 8)] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (start, end) = super::locate(&image).unwrap();
            let abi = arguments::abi(&image).unwrap();
            assert_eq!(
                arguments::read(
                    image.read(start, end - start).unwrap(),
                    start,
                    abi,
                    arguments::stack_probe(&image, abi)
                ),
                Ok(expected),
                "{variable}"
            );
            assert_eq!(super::entry(&image), Ok(start), "{variable}");
        }
    }
}
