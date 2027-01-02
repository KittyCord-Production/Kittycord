use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::{external_callees_of, functions_referencing};
use crate::plugin_api::audio_player;
use crate::utils::arguments::{Abi, abi};
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Follow, Image, Own};
use crate::utils::ops::{Cond, Op};

static NATIVE_AUDIO_TRAMP: AtomicUsize = AtomicUsize::new(0);
static PLAY_FLAG: AtomicBool = AtomicBool::new(false);

// A smaller table of 16 sound paths exists too.
const MOST_SOUNDS_IN_OTHER_TABLES: usize = 32;
// Option<Cow<[u8]>> is { tag, pointer, length }, any other tag is the capacity of an owned buffer.
const BORROWED: usize = usize::MAX;
const NO_BYTES: usize = usize::MAX - 1;

#[derive(Debug, Clone, Copy)]
pub struct NativeAudioTargets {
    pub play_bundled_core: usize,
    pub play_flag: bool,
}

fn hookable(image: &Image, targets: &NativeAudioTargets) -> Result<(), String> {
    use crate::utils::arguments::forwards;

    if image.arm64 {
        return Ok(());
    }
    // The volume takes a slot of its own only on Windows.
    let slots = if abi(image) == Ok(Abi::Win64) { 8 } else { 7 };
    forwards(image, targets.play_bundled_core, slots)
        .map_err(|refusal| refusal.describe("NativeAudio: play_bundled_core"))
}

pub fn locate_native_audio(image: &Image) -> Result<NativeAudioTargets, String> {
    let voice_fns = functions_referencing(image, b"voice sound: off");
    if voice_fns.len() != 1 {
        return Err(format!("play_voice_sound not unique ({} matches)", voice_fns.len()));
    }
    let notif_fns = functions_referencing(image, b"notification sound: playing");
    if notif_fns.len() != 1 {
        return Err(format!(
            "play_notification_sound not unique ({} matches)",
            notif_fns.len()
        ));
    }
    let play_voice = *voice_fns.iter().next().unwrap();
    let play_notif = *notif_fns.iter().next().unwrap();

    let voice_c: HashSet<usize> = external_callees_of(image, play_voice).into_iter().collect();
    let notif_c: HashSet<usize> = external_callees_of(image, play_notif).into_iter().collect();
    let s0: HashSet<usize> = voice_c.intersection(&notif_c).copied().collect();

    let mut s1 = s0.clone();
    for &f in &s0 {
        for c in external_callees_of(image, f) {
            s1.insert(c);
        }
    }

    let through_small = Callees {
        own: Own::Dropped(Follow::SmallCallees),
        ..Callees::DIRECT
    };
    let callees_through_thunks =
        |func: usize| -> HashSet<usize> { image.callees(func, through_small).into_iter().collect() };

    // Soundboard & soundmoji players share `ensure_sound_thread` and `Sender::<Command>::send`
    // with `play_bundled_core`, whereas generic runtime helpers in `S0` do not.
    let sound_module = play_voice.min(play_notif)..play_voice.max(play_notif);
    let players = |keyed: &[u8], short: &[u8]| match functions_referencing(image, keyed) {
        found if found.is_empty() => functions_referencing(image, short)
            .into_iter()
            .filter(|f| sound_module.contains(f))
            .collect(),
        found => found,
    };
    let sb_fns = players(b"soundboard sound, by key", b"soundboard sound");
    if sb_fns.len() != 1 {
        return Err(format!("play_soundboard not unique ({} matches)", sb_fns.len()));
    }
    let sm_fns = players(b"soundmoji, by key", b"soundmoji");
    if sm_fns.len() != 1 {
        return Err(format!("play_soundmoji not unique ({} matches)", sm_fns.len()));
    }
    let sb_c = callees_through_thunks(*sb_fns.iter().next().unwrap());
    let sm_c = callees_through_thunks(*sm_fns.iter().next().unwrap());
    let sound_thread_helpers: HashSet<usize> = sb_c.intersection(&sm_c).copied().filter(|f| !s0.contains(f)).collect();

    let mut hits = Vec::new();
    for f in s1 {
        let Some((fs, fe)) = image.function_bounds(f) else {
            continue;
        };
        if !(0x80..=0x400).contains(&(fe - fs)) {
            continue;
        }
        let shared = callees_through_thunks(f)
            .into_iter()
            .filter(|c| sound_thread_helpers.contains(c))
            .count();
        if (shared >= 2 || (shared == 1 && s0.contains(&f)))
            && image.call_refs(f).iter().any(|site| sound_module.contains(site))
        {
            hits.push((shared < 2, f));
        }
    }
    hits.sort_unstable();
    hits.dedup();
    // On x86 canary the core reaches the sound thread through one helper, the players call it directly.
    let one_helper = hits.first().is_some_and(|&(one, _)| one);
    let hits: Vec<usize> = hits
        .into_iter()
        .filter(|&(one, _)| one == one_helper)
        .map(|(_, f)| f)
        .collect();
    let [play_bundled_core] = hits[..] else {
        return Err(format!("play_bundled_core not unique ({} matches)", hits.len()));
    };

    // Newer cores take a should-play bool in the old route slot and the route in the old fallback slot.
    let slot = if abi(image) == Ok(Abi::Win64) { 4 } else { 3 };
    let play_flag = image.function_bounds(play_bundled_core).is_some_and(|(s, e)| {
        let tested = flow::walk(image, s, e, |insn, state| match (insn.op, state.test(insn)) {
            (Op::Call(_), _) => ControlFlow::Break(false),
            (_, Some(test))
                if test.lhs == Value::Argument(slot) && matches!(test.cond, Cond::Equal | Cond::NotEqual) =>
            {
                ControlFlow::Break(matches!(
                    (test.rhs, test.and),
                    (Value::Constant(0), false) | (Value::Constant(1), true)
                ))
            }
            _ => ControlFlow::Continue(()),
        });
        tested == Some(true)
    });

    Ok(NativeAudioTargets {
        play_bundled_core,
        play_flag,
    })
}

// The bundled sounds are a table of (path, bytes) slices sorted by path.
fn locate_bundled(image: &Image) -> Result<Vec<(String, usize, usize)>, String> {
    let word = size_of::<usize>();
    let read_usize = |at: usize| Some(usize::from_ne_bytes(image.read(at, word)?.try_into().ok()?));
    let path = |entry: usize| -> Option<String> {
        let (at, len) = (read_usize(entry)?, read_usize(entry + word)?);
        let text = std::str::from_utf8(image.read(at, len.min(64))?).ok()?;
        Some(text.strip_prefix("sounds/")?.strip_suffix(".mp3")?.to_owned())
    };
    for at in image.find(b".mp3") {
        let Some(start) = (1..64)
            .map(|back| at - back)
            .find(|&start| image.read(start, 7) == Some(&b"sounds/"[..]))
        else {
            continue;
        };
        let Some(mut entry) = image
            .pointer_refs(start)
            .into_iter()
            .find(|&entry| path(entry).is_some())
        else {
            continue;
        };
        while path(entry - 4 * word).is_some() {
            entry -= 4 * word;
        }
        let mut sounds = Vec::new();
        while let Some(name) = path(entry) {
            let (Some(bytes), Some(len)) = (read_usize(entry + 2 * word), read_usize(entry + 3 * word)) else {
                break;
            };
            if image.read(bytes, len).is_none() {
                return Err(format!("the bytes of the bundled sound {name} are outside of Phoenix"));
            }
            sounds.push((name, bytes, len));
            entry += 4 * word;
        }
        if sounds.len() >= MOST_SOUNDS_IN_OTHER_TABLES {
            return Ok(sounds);
        }
    }
    Err("bundled sound table not found".to_owned())
}

type SoundpackSound = extern "Rust" fn(u8, &str) -> (*const u8, usize);

// The ids come from Phoenix's help text, their enum order from the pointer table its variant names are read from.
fn locate_soundpacks(image: &Image) -> Result<(Vec<String>, usize), String> {
    const LIST: &[u8] = b"a sound pack id (";
    let at = *image.find(LIST).first().ok_or("sound pack ids not found")?;
    let text = image.read(at + LIST.len(), 256).ok_or("sound pack ids are cut off")?;
    let end = text
        .iter()
        .position(|&b| b == b')')
        .ok_or("sound pack ids are cut off")?;
    let ids: Vec<&str> = std::str::from_utf8(&text[..end])
        .map_err(|_| "sound pack ids are not text")?
        .split(", ")
        .collect();
    let word = size_of::<usize>();
    let id_at = |slot: usize| {
        let name = image.read_uint(slot, word)?;
        ids.iter()
            .position(|id| image.read(name, id.len()) == Some(id.as_bytes()))
    };
    let longest = ids.iter().max_by_key(|id| id.len()).ok_or("no sound pack ids")?;
    let packs = image
        .find(longest.as_bytes())
        .into_iter()
        .flat_map(|at| image.pointer_refs(at))
        .find_map(|mut slot| {
            while id_at(slot - word).is_some() {
                slot -= word;
            }
            let order: Vec<usize> = (0..=ids.len()).map_while(|i| id_at(slot + i * word)).collect();
            let mut seen = order.clone();
            seen.sort_unstable();
            seen.dedup();
            (order.len() == ids.len() && seen.len() == ids.len())
                .then(|| order.iter().map(|&i| ids[i].to_owned()).collect::<Vec<_>>())
        })
        .ok_or("sound pack table not found")?;
    let step = if image.arm64 { 4 } else { 16 };
    // Windows has no unwind entry for a leaf, its entry is the nearest direct call target before the site.
    let entry = |site: usize| {
        image.function_start(site).or_else(|| {
            (0..256)
                .map(|i| site / step * step - i * step)
                .find(|&at| !image.call_refs(at).is_empty())
        })
    };
    let [first, second, third] = [&b"bit_message1"[..], b"halloween_message1", b"winter_call_calling"].map(|anchor| {
        image
            .find(anchor)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(entry)
            .collect::<BTreeSet<usize>>()
    });
    let found: Vec<usize> = first
        .into_iter()
        .filter(|f| second.contains(f) && third.contains(f))
        .collect();
    let [sound] = found[..] else {
        return Err(format!("Soundpack::sound not unique ({} matches)", found.len()));
    };
    if image
        .function_bounds(sound)
        .is_some_and(|(start, end)| !image.calls_in(start, end).is_empty())
    {
        return Err("Soundpack::sound makes calls".to_owned());
    }
    Ok((packs, sound))
}

unsafe extern "C-unwind" fn play_bundled_core_detour(
    name_ptr: *const u8,
    name_len: usize,
    bytes: *mut u8,
    volume: f32,
    play_or_route: u8,
    id_present: u64,
    id_val: u64,
    route_or_fallback: *mut u8,
) {
    let orig: unsafe extern "C-unwind" fn(*const u8, usize, *mut u8, f32, u8, u64, u64, *mut u8) =
        std::mem::transmute(NATIVE_AUDIO_TRAMP.load(Ordering::Acquire));
    let name = if !name_ptr.is_null() && name_len > 0 && name_len <= 128 {
        std::str::from_utf8(std::slice::from_raw_parts(name_ptr, name_len)).ok()
    } else {
        None
    };
    let (silent, skip) = if PLAY_FLAG.load(Ordering::Acquire) {
        (0, play_or_route == 0)
    } else {
        (2, play_or_route == 2)
    };
    let play = |name: *const u8, len: usize, volume: f32, play_or_route: u8| {
        orig(
            name,
            len,
            bytes,
            volume,
            play_or_route,
            id_present,
            id_val,
            route_or_fallback,
        );
    };
    let processed = name
        .filter(|_| !skip)
        .and_then(|name| std::panic::catch_unwind(|| audio_player::process_bundled(name, f64::from(volume))).ok()?);
    let Some(sound) = processed else {
        return play(name_ptr, name_len, volume, play_or_route);
    };
    // Phoenix still runs for a silent sound, it drops the bytes.
    if sound.volume <= 0.0 {
        return play(name_ptr, name_len, 0.0, silent);
    }
    let volume = (sound.volume / 100.0) as f32;
    if sound.speed == 1.0 && name == Some(sound.audio.as_str()) {
        return play(name_ptr, name_len, volume, play_or_route);
    }
    let cow = bytes.cast::<usize>();
    if sound.speed == 1.0
        && !cow.is_null()
        && matches!(cow.read_unaligned(), BORROWED | NO_BYTES)
        && let Some(bundled) = audio_player::bundled(&sound.audio)
    {
        cow.cast::<[usize; 3]>()
            .write_unaligned([BORROWED, bundled.as_ptr() as usize, bundled.len()]);
        return play(sound.audio.as_ptr(), sound.audio.len(), volume, play_or_route);
    }
    play(name_ptr, name_len, 0.0, silent);
    audio_player::play_for_phoenix(sound);
}

pub fn install(image: &Image) -> Vec<String> {
    let mut status = vec![install_hook(image)];
    match locate_bundled(image) {
        Ok(sounds) => audio_player::set_bundled(
            sounds
                .into_iter()
                // SAFETY: the bytes are constants inside Phoenix's image, which stays loaded.
                .map(|(name, bytes, len)| (name, unsafe { std::slice::from_raw_parts(bytes as *const u8, len) }))
                .collect(),
        ),
        Err(err) => status.push(format!("NativeAudio: {err}, plugins cannot play Discord's sounds")),
    }
    match locate_soundpacks(image) {
        Ok((packs, sound)) => {
            // SAFETY: the locator checked that the function is Soundpack::sound, which makes no calls.
            let sound: SoundpackSound = unsafe { std::mem::transmute(sound) };
            audio_player::set_soundpacks(
                packs
                    .into_iter()
                    .enumerate()
                    .map(|(index, pack)| {
                        let variants = audio_player::default_audio_names()
                            .into_iter()
                            .filter_map(|name| {
                                let (at, len) = sound(index as u8, name);
                                if at == name.as_ptr() {
                                    return None;
                                }
                                let variant = std::str::from_utf8(image.read(at as usize, len)?).ok()?;
                                Some((name.to_owned(), variant.to_owned()))
                            })
                            .collect();
                        (pack, variants)
                    })
                    .collect(),
            );
        }
        Err(err) => status.push(format!("NativeAudio: {err}, plugins cannot read Discord's sound packs")),
    }
    status
}

fn install_hook(image: &Image) -> String {
    let target = match locate_native_audio(image) {
        Ok(target) => target,
        Err(err) => return format!("NativeAudio: {err}"),
    };
    if let Err(refusal) = hookable(image, &target) {
        return refusal;
    }
    PLAY_FLAG.store(target.play_flag, Ordering::Release);
    // SAFETY: the detour has the arguments of play_bundled_core and forwards them all.
    let hooked = unsafe {
        Hook::install(
            target.play_bundled_core,
            play_bundled_core_detour as *const () as usize,
            &NATIVE_AUDIO_TRAMP,
        )
    };
    match hooked {
        Ok(_) => format!(
            "NativeAudio: hooked play_bundled_core at {:#x}",
            target.play_bundled_core - image.base
        ),
        Err(err) => format!("NativeAudio: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_x86_sites() {
        use crate::utils::arguments::{Abi, abi, forwards};
        use crate::utils::pins::{Address, Byte, Pins};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "native_audio");
            let play_slots = if abi(&image) == Ok(Abi::Win64) { 8 } else { 7 };
            let audio = locate_native_audio(&image)
                .ok()
                .filter(|t| forwards(&image, t.play_bundled_core, play_slots).is_ok());
            pins.pin("play_bundled_core", audio.map(|t| at(t.play_bundled_core)));
            pins.pin("play_flag", audio.map(|t| Byte(u8::from(t.play_flag))));
        }
    }

    #[test]
    fn locates_the_bundled_sounds() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let sounds = locate_bundled(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let (_, bytes, len) = sounds.iter().find(|(name, ..)| name == "message1").unwrap();
            assert!(*len > 1000);
            assert!(matches!(image.read(*bytes, 3), Some(b"ID3" | [0xff, ..])));
            crate::utils::pins::Pins::open(&image, "bundled_sounds")
                .pin("count", crate::utils::pins::Count(sounds.len()));
        }
    }

    #[test]
    fn locates_the_sound_packs() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (packs, sound) = locate_soundpacks(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            assert_eq!(packs.first().map(String::as_str), Some("classic"), "{variable}");
            let mut pins = crate::utils::pins::Pins::open(&image, "sound_packs");
            pins.address("sound", sound);
            pins.pin("count", crate::utils::pins::Count(packs.len()));
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        let Some((_mem, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let native_audio = locate_native_audio(&image).expect("NativeAudio");
        assert!(native_audio.play_bundled_core > image.base);
        let mut pins = crate::utils::pins::Pins::open(&image, "native_audio");
        pins.address("play_bundled_core", native_audio.play_bundled_core);
        pins.pin("play_flag", crate::utils::pins::Byte(u8::from(native_audio.play_flag)));
    }
}
