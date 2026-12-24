use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};

use iced_x86::{Code, Mnemonic};

use super::locate::{functions_referencing, x86_code};
use crate::api::settings_model;
use crate::utils::image::{Callees, Image};

static BOOST_GOAL: OnceLock<usize> = OnceLock::new();

// The channel list tests the optional boost goal before appending its row and key.
// Require the skip branch to span that key but not the following actions divider.
fn boost_goal(image: &Image) -> Option<usize> {
    let mut sites = Vec::new();
    for label in image.find(b"boost-goaldivider-actions") {
        for key in image.lea_refs(label) {
            let Some(start) = image.function_start(key) else {
                continue;
            };
            let Some(divider) = image
                .lea_refs(label + b"boost-goal".len())
                .into_iter()
                .filter(|&at| at > key && image.function_start(at) == Some(start))
                .min()
            else {
                continue;
            };
            for pair in x86_code(image, start, key).windows(2) {
                let [test, skip] = pair else { continue };
                if test.code() == Code::Test_rm8_imm8
                    && test.immediate8() == 1
                    && skip.mnemonic() == Mnemonic::Je
                    && (key + 1..divider).contains(&(skip.near_branch_target() as usize))
                {
                    sites.push(test.next_ip() as usize - 1);
                }
            }
        }
    }
    let [site] = sites[..] else { return None };
    Some(site)
}

static DECORATIONS: OnceLock<[usize; 2]> = OnceLock::new();

// The avatar chooses between two optional images before constructing the sprite.
// Follow the first fallback to the second and verify that the last one produces None.
fn decorations(image: &Image) -> Option<[usize; 2]> {
    let sprites = functions_referencing(image, b"decoration-sprite");
    let mut sites = Vec::new();
    for key in image.find(b"mana-avatar").into_iter().flat_map(|at| image.lea_refs(at)) {
        let Some(start) = image.function_start(key) else {
            continue;
        };
        if !image
            .callees(start, Callees::CALLS)
            .iter()
            .any(|at| sprites.contains(at))
        {
            continue;
        }
        let code = x86_code(image, start, key);
        let absent = |cmp: &iced_x86::Instruction, branch: &iced_x86::Instruction| {
            cmp.code() == Code::Cmp_rm64_imm8 && cmp.immediate8() == 255 && branch.code() == Code::Je_rel8_64
        };
        for pair in code.windows(2) {
            if !absent(&pair[0], &pair[1]) {
                continue;
            }
            let Some(fallback) = code.windows(5).find(|w| w[0].ip() == pair[1].near_branch_target()) else {
                continue;
            };
            if fallback[0].code() != Code::Mov_r64_rm64
                || !absent(&fallback[3], &fallback[4])
                || fallback[0].op0_register() != fallback[3].op0_register()
            {
                continue;
            }
            if code.iter().any(|i| {
                i.ip() == fallback[4].near_branch_target()
                    && i.code() == Code::Mov_rm64_imm32
                    && i.immediate32() == u32::MAX
                    && i.op0_register() == fallback[0].op0_register()
            }) {
                sites.push([pair[1].ip() as usize, fallback[4].ip() as usize]);
            }
        }
    }
    let [pair] = sites[..] else { return None };
    Some(pair)
}

static CHAT_DECORATION: OnceLock<usize> = OnceLock::new();

// Chat builds the static and animated decoration URLs together. Find the guard
// that skips both calls for a user with no decoration.
fn chat_decoration(image: &Image) -> Option<usize> {
    let mut sites = Vec::new();
    let parents = |target| {
        image
            .call_refs(target)
            .into_iter()
            .filter_map(|at| image.function_start(at))
            .collect::<Vec<_>>()
    };
    for url in functions_referencing(image, b"\xc0\x1b/avatar-decoration-presets/") {
        for asset in parents(url).into_iter().flat_map(parents) {
            let calls = image.call_refs(asset);
            let [first, second] = calls[..] else { continue };
            let start = image.function_start(first)?;
            if image.function_start(second) != Some(start) {
                continue;
            }
            let code = x86_code(image, start, first);
            for pair in code.windows(2) {
                if pair[0].code() == Code::Cmp_rm64_imm8
                    && pair[0].immediate8() == 2
                    && pair[1].code() == Code::Je_rel32_64
                {
                    let target = pair[1].near_branch_target() as usize;
                    if target > second
                        && image.function_start(target) == Some(start)
                        && x86_code(image, first, second)
                            .iter()
                            .any(|i| i.mnemonic() == Mnemonic::Je && i.near_branch_target() as usize == target)
                    {
                        sites.push(pair[1].ip() as usize);
                    }
                }
            }
        }
    }
    let [site] = sites[..] else { return None };
    Some(site)
}

static FRAME: OnceLock<usize> = OnceLock::new();

// The card and its overflow layer share the same frame sizing function.
// Its minimum-size check returns None before allocating the frame artwork.
fn frame_check(image: &Image) -> Option<usize> {
    let callees = |key: &[u8]| {
        functions_referencing(image, key)
            .into_iter()
            .flat_map(|at| image.callees(at, Callees::CALLS))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let card = callees(b"cosmetic.profile-frame");
    let cover = callees(b"profile-frame-cover-");
    let mut sites = Vec::new();
    for &start in card.intersection(&cover) {
        let Some((_, end)) = image.function_bounds(start) else {
            continue;
        };
        let code = x86_code(image, start, end);
        for pair in code.windows(2) {
            if pair[0].mnemonic() != Mnemonic::Ucomiss || pair[1].code() != Code::Jbe_rel32_64 {
                continue;
            }
            let target = pair[1].near_branch_target();
            if target > pair[1].ip()
                && code.iter().any(|i| {
                    i.ip() == target
                        && i.code() == Code::Mov_rm64_imm32
                        && i.memory_base() != iced_x86::Register::None
                        && i.memory_displacement64() == 0
                        && i.immediate32() == u32::MAX
                })
            {
                sites.push(pair[1].ip() as usize);
            }
        }
    }
    let [site] = sites[..] else { return None };
    Some(site)
}

fn skip_if_absent(site: usize, hide: bool) {
    // SAFETY: the verified near JE and NOP + JMP share the same length and destination.
    if !unsafe { crate::utils::sys::write_code(site, if hide { &[0x90, 0xe9] } else { &[0x0f, 0x84] }) } {
        crate::log("Declutter: could not update cosmetic visibility");
    }
}

static EFFECT: OnceLock<usize> = OnceLock::new();

fn profile_effect(image: &Image) -> Option<usize> {
    let mut sites = Vec::new();
    for variant in functions_referencing(image, b"profile-effect-variant") {
        for at in image.call_refs(variant) {
            let start = image.function_start(at)?;
            // The accessibility guard and missing-effect check return the same empty element.
            for w in x86_code(image, start, at).windows(3) {
                if w[0].mnemonic() == Mnemonic::Jne
                    && w[1].code() == Code::Cmp_rm64_imm8
                    && w[1].immediate8() == 255
                    && w[2].code() == Code::Je_rel32_64
                    && w[0].near_branch_target() == w[2].near_branch_target()
                {
                    sites.push(w[2].ip() as usize);
                }
            }
        }
    }
    let [site] = sites[..] else { return None };
    Some(site)
}

fn apply_effect() {
    if let Some(&site) = EFFECT.get() {
        skip_if_absent(
            site,
            settings_model::get_or("plugins.Declutter.enabled", false)
                && settings_model::get_or("plugins.Declutter.removeProfileEffect", true),
        );
    }
}

fn apply_frames() {
    let Some(&site) = FRAME.get() else { return };
    let hide = settings_model::get_or("plugins.Declutter.enabled", false)
        && settings_model::get_or("plugins.Declutter.removeProfileFrame", true);
    // SAFETY: the verified near JBE and NOP + JMP use the same displacement.
    if !unsafe { crate::utils::sys::write_code(site, if hide { &[0x90, 0xe9] } else { &[0x0f, 0x86] }) } {
        crate::log("Declutter: could not update frame visibility");
    }
}

fn apply_decorations() {
    let hide = settings_model::get_or("plugins.Declutter.enabled", false)
        && settings_model::get_or("plugins.Declutter.removeAvatarDecoration", false)
        && !settings_model::get_or("plugins.Decor.enabled", false);
    if let Some(&site) = CHAT_DECORATION.get() {
        skip_if_absent(site, hide);
    }
    let Some(sites) = DECORATIONS.get() else { return };
    for &site in sites {
        // SAFETY: both sites are short JE instructions. JMP keeps the same displacement.
        if !unsafe { crate::utils::sys::write_code(site, &[if hide { 0xeb } else { 0x74 }]) } {
            crate::log("Declutter: could not update decoration visibility");
        }
    }
}

fn apply_boost() {
    let Some(&site) = BOOST_GOAL.get() else { return };
    let hide = settings_model::get_or("plugins.Declutter.enabled", false)
        && settings_model::get_or("plugins.Declutter.removeServerBoostInfo", true);
    // SAFETY: only the verified test's single-byte mask changes. Zero takes the normal absent-row branch.
    if !unsafe { crate::utils::sys::write_code(site, &[u8::from(!hide)]) } {
        crate::log("Declutter: could not update boost goal visibility");
    }
}

fn changed(path: &str) {
    let all = path == "plugins.Declutter.enabled";
    if all || path == "plugins.Declutter.removeProfileEffect" {
        apply_effect();
    }
    if all || path == "plugins.Declutter.removeProfileFrame" {
        apply_frames();
    }
    if all
        || matches!(
            path,
            "plugins.Declutter.removeAvatarDecoration" | "plugins.Decor.enabled"
        )
    {
        apply_decorations();
    }
    if all || path == "plugins.Declutter.removeServerBoostInfo" {
        apply_boost();
    }
}

pub fn install(image: &Image) -> String {
    if let Some((target, field)) = name_preference(image) {
        let _ = NAME_FIELD.set(field);
        // SAFETY: the preference callback takes an output buffer and the app.
        if let Err(e) = unsafe {
            crate::utils::hook::Hook::install(target, name_preferences as *const () as usize, &NAME_PREFERENCE)
        } {
            crate::log(&format!("Declutter: preference {e}"));
        }
    } else {
        crate::log("Declutter: preference not found");
    }
    if let Some(target) = emoji_rows(image) {
        // SAFETY: the category builder takes the three arguments forwarded by filter_rows.
        if let Err(error) =
            unsafe { crate::utils::hook::Hook::install(target, filter_rows as *const () as usize, &EMOJI_ROWS) }
        {
            crate::log(&format!("Declutter: emoji rows {error}"));
        }
    } else {
        crate::log("Declutter: emoji rows unavailable");
    }
    fn register<T>(slot: &OnceLock<T>, site: Option<T>, name: &str) {
        if let Some(site) = site {
            let _ = slot.set(site);
        } else {
            crate::log(&format!("Declutter: {name} check not found"));
        }
    }
    register(&EFFECT, profile_effect(image), "profile effect");
    register(&FRAME, frame_check(image), "profile frame");
    register(&CHAT_DECORATION, chat_decoration(image), "chat decoration");
    register(&DECORATIONS, decorations(image), "avatar decoration");
    register(&BOOST_GOAL, boost_goal(image), "boost goal");
    if settings_model::get_or("plugins.Declutter.enabled", false) {
        changed("plugins.Declutter.enabled");
    }
    settings_model::on_change(changed);
    "Declutter: registered visibility settings".into()
}

static EMOJI_ROWS: AtomicUsize = AtomicUsize::new(0);

fn emoji_rows(image: &Image) -> Option<usize> {
    let mut found = std::collections::BTreeSet::new();
    for picker in functions_referencing(image, b"premium emoji") {
        for target in image.callees(picker, Callees::CALLS) {
            let Some((_, end)) = image.function_bounds(target) else {
                continue;
            };
            let code = x86_code(image, target, end.min(target + 1024));
            if code.windows(3).any(|w| {
                w[0].code() == Code::Mov_r64_rm64
                    && w[0].memory_base() == iced_x86::Register::RDX
                    && w[0].memory_displacement64() == 8
                    && w[1].code() == Code::Mov_r64_rm64
                    && w[1].memory_base() == iced_x86::Register::RDX
                    && w[1].memory_displacement64() == 16
                    && w[2].code() == Code::Imul_r64_rm64_imm8
                    && w[2].immediate8() == 120
            }) && code
                .iter()
                .any(|i| i.code() == Code::Mov_rm64_r64 && i.memory_displacement64() == 96)
                && code
                    .iter()
                    .any(|i| i.mnemonic() == Mnemonic::Lea && i.memory_displacement64() == 32)
            {
                if let Err(e) = crate::utils::arguments::forwards(image, target, 3) {
                    crate::log(&e.describe("Declutter: picker"));
                    continue;
                }
                found.insert(target);
            }
        }
    }
    (found.len() == 1).then(|| *found.first().unwrap())
}

type Rows = unsafe extern "C-unwind" fn(usize, *const usize, usize) -> usize;

unsafe extern "C-unwind" fn filter_rows(out: usize, model: *const usize, query: usize) -> usize {
    // SAFETY: the verified picker helper borrows its input and returns the new model through out.
    let original: Rows = unsafe { std::mem::transmute(EMOJI_ROWS.load(Ordering::Acquire)) };
    if !settings_model::get_or("plugins.Declutter.enabled", false)
        || !settings_model::get_or("plugins.Declutter.removeUnavailableEmojiPicker", true)
    {
        return unsafe { original(out, model, query) };
    }
    // Keep category indices stable. The rail and grid both refer to the same table.
    type Row = [std::mem::MaybeUninit<usize>; 4];
    // SAFETY: the builder reads two Vec headers followed by four words. Rows
    // are borrowed for this call only. Phoenix clones the entries it retains.
    unsafe {
        let categories = model.add(1).read() as *const u8;
        let count = model.add(2).read();
        let rows = model.add(4).read() as *const Row;
        let len = model.add(5).read();
        if count == 0 || len == 0 || count > 4096 || len > 100_000 {
            return original(out, model, query);
        }
        let locked = |i: usize| {
            let category = categories.add(i * 120);
            category.add(113).read() == 3 && category.add(112).read() == 1
        };
        if !(0..count).any(locked) {
            return original(out, model, query);
        }
        let mut visible = Vec::new();
        for row in std::slice::from_raw_parts(rows, len) {
            // The header stores its index in word 1, a content row after its Vec.
            let header = (row[0].assume_init() as isize) < 0;
            let index = row[if header { 1 } else { 3 }].assume_init();
            if index >= count {
                return original(out, model, query);
            }
            if !locked(index) {
                visible.push(*row);
            }
        }
        // Phoenix inserts a divider at the boundary of each locked group, even
        // for empty sections. Omit those boundaries in the temporary layout only.
        type Category = [std::mem::MaybeUninit<usize>; 15];
        let mut layout = std::slice::from_raw_parts(categories.cast::<Category>(), count).to_vec();
        for (index, section) in layout.iter_mut().enumerate() {
            if locked(index) {
                section.as_mut_ptr().cast::<u8>().add(112).write(0);
            }
        }
        let mut view = model.cast::<[std::mem::MaybeUninit<usize>; 10]>().read();
        view[0].write(layout.capacity());
        view[1].write(layout.as_ptr() as usize);
        view[3].write(visible.capacity());
        view[4].write(visible.as_ptr() as usize);
        view[5].write(visible.len());
        original(out, view.as_ptr().cast(), query)
    }
}

// The profile's styled name builder falls back to plain text for missing
// cosmetics, disabled name styles or reduced motion. The profile also reads
// the same accessibility snapshot directly. Require both paths to agree.
fn name_preference(image: &Image) -> Option<(usize, usize)> {
    let mut matches = std::collections::BTreeSet::new();
    for profile in functions_referencing(image, b"profile-tagprofile-tag-select") {
        let calls = image.callees(profile, Callees::CALLS);
        for &builder in &calls {
            let Some((_, end)) = image.function_bounds(builder) else {
                continue;
            };
            let code = x86_code(image, builder, end.min(builder + 256));
            for w in code.windows(5) {
                if w[0].code() != Code::Call_rel32_64
                    || !calls.contains(&(w[0].near_branch_target() as usize))
                    || w[1].code() != Code::Cmp_rm8_imm8
                    || w[1].immediate8() != 1
                    || w[2].mnemonic() != Mnemonic::Jne
                    || w[3].code() != Code::Cmp_rm8_imm8
                    || w[3].immediate8() != 0
                    || w[4].mnemonic() != Mnemonic::Jne
                    || w[2].near_branch_target() != w[4].near_branch_target()
                {
                    continue;
                }
                let offset = w[1].memory_displacement64() as usize;
                let target = w[0].near_branch_target() as usize;
                if offset < 16
                    && code.windows(2).any(|p| {
                        p[0].code() == Code::Cmp_rm64_imm8
                            && p[0].immediate8() == 255
                            && p[1].mnemonic() == Mnemonic::Je
                            && p[1].near_branch_target() == w[2].near_branch_target()
                    })
                    && crate::utils::arguments::forwards(image, target, 2).is_ok()
                {
                    matches.insert((target, offset));
                }
            }
        }
    }
    (matches.len() == 1).then(|| *matches.first().unwrap())
}

static NAME_PREFERENCE: AtomicUsize = AtomicUsize::new(0);
static NAME_FIELD: OnceLock<usize> = OnceLock::new();

unsafe extern "C-unwind" fn name_preferences(out: *mut u8, app: usize) -> *mut u8 {
    type Preferences = unsafe extern "C-unwind" fn(*mut u8, usize) -> *mut u8;
    // SAFETY: the builder receives a caller-owned accessibility snapshot.
    let original: Preferences = unsafe { std::mem::transmute(NAME_PREFERENCE.load(Ordering::Acquire)) };
    let result = unsafe { original(out, app) };
    if result == out
        && !out.is_null()
        && let Some(&field) = NAME_FIELD.get()
        && settings_model::get_or("plugins.Declutter.enabled", false)
        && settings_model::get_or("plugins.Declutter.removeDisplayNameStyles", true)
    {
        // SAFETY: only the byte checked by the name renderer changes, never the stored preference.
        unsafe { out.add(field).write(0) };
    }
    result
}
