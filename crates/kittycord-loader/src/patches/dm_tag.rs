//! The staff tag in a DM header. Discord asks a status function beside the partner's name what the
//! tag should say: 1 is its staff tag, 0 is "Not Staff" and 2 shows no tag. Its DM header builds the
//! tag through one builder and two translations. For a Kittycord team member the builder runs with a
//! tag status and the translations return the team's label instead, also where Discord shows nothing.

use std::cell::Cell;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::{functions_referencing, x86_code};
use crate::plugins::natives;
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::Image;
use crate::utils::intern::Interner;

const STAFF: u8 = 1;
const MOST_TEAM: usize = 512;
const MOST_LABEL: usize = 64;
const MOST_LABELS: usize = 64;
const MOST_LABEL_BYTES: usize = 4096;
static LABELS: Interner = Interner::new("dm tag labels", MOST_LABELS, MOST_LABEL_BYTES);
const TAG_KEY: &str = "DM_HEADER_TEAM_TAG";
const HASH_BASE: u64 = 0x444D_5441_4700_0000;

#[repr(C)]
struct Untranslated {
    text: *const u8,
    len: usize,
    one: usize,
    zero: usize,
}

type StatusFn = extern "C-unwind" fn(usize, u64) -> u8;
type CloneFn = extern "C-unwind" fn(usize, u64) -> usize;
type ResetFn = extern "C-unwind" fn(usize, usize, usize) -> usize;
type TagFn = extern "C-unwind" fn(usize, usize, u8) -> usize;
type TranslateFn = extern "C-unwind" fn(usize, *const u8, usize, u64, *const Untranslated) -> usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Targets {
    pub status: usize,
    pub status_site: usize,
    pub reset: usize,
    pub reset_site: usize,
    pub clone: usize,
    pub clone_site: usize,
    pub tag: usize,
    pub tag_site: usize,
    pub translate: usize,
    pub text_sites: [usize; 2],
}

static STATUS: AtomicUsize = AtomicUsize::new(0);
static RESET: AtomicUsize = AtomicUsize::new(0);
static CLONE: AtomicUsize = AtomicUsize::new(0);
static TAG: AtomicUsize = AtomicUsize::new(0);
static TRANSLATE: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

static TEAM: RwLock<Vec<(u64, &'static str)>> = RwLock::new(Vec::new());

thread_local! {
    static CHANNEL: Cell<u64> = const { Cell::new(0) };
    static LABEL: Cell<Option<&'static str>> = const { Cell::new(None) };
}

fn single<T>(mut found: Vec<T>, what: &str) -> Result<T, String> {
    match found.len() {
        1 => Ok(found.remove(0)),
        count => Err(format!("{what} not unique ({count} matches)")),
    }
}

fn calls_in(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    x86_code(image, start, end)
        .into_iter()
        .filter(|insn| insn.is_call_near())
        .map(|insn| (insn.ip() as usize, insn.near_branch_target() as usize))
        .collect()
}

fn dedup(mut found: Vec<usize>) -> Vec<usize> {
    found.sort_unstable();
    found.dedup();
    found
}

fn tag_builder(image: &Image) -> Result<usize, String> {
    single(
        dedup(
            functions_referencing(image, b"dm-header-staff-tag")
                .into_iter()
                .collect(),
        ),
        "dm header tag builder",
    )
}

fn view(image: &Image, tag: usize) -> Result<usize, String> {
    let callers: Vec<usize> = image
        .call_refs(tag)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    single(dedup(callers), "dm header view")
}

fn staff_text(image: &Image, tag: usize, end: usize) -> Result<usize, String> {
    let keys = dedup(
        functions_referencing(image, b"STAFF_BADGE_TOOLTIP")
            .into_iter()
            .collect(),
    );
    let callees: Vec<usize> = calls_in(image, tag, end)
        .into_iter()
        .map(|(_, target)| target)
        .filter(|target| keys.contains(target))
        .collect();
    single(dedup(callees), "dm header staff text")
}

fn props_builder(image: &Image, status: usize) -> Result<usize, String> {
    let callers: Vec<usize> = image
        .call_refs(status)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    single(dedup(callers), "dm header props builder")
}

fn status(image: &Image) -> Result<usize, String> {
    let add = dedup(functions_referencing(image, b"ADD_TO_DM").into_iter().collect());
    let invite = dedup(
        functions_referencing(image, b"INVITE_TO_GROUP_DM")
            .into_iter()
            .collect(),
    );
    let staff = dedup(functions_referencing(image, b"staff\x00").into_iter().collect());
    // Anchor one: the callee every DM header props builder calls that reads the staff role.
    let mut by_builder = Vec::new();
    for &builder in &add {
        if !invite.contains(&builder) {
            continue;
        }
        let Some((_, end)) = image.function_bounds(builder) else {
            continue;
        };
        for (_, target) in calls_in(image, builder, end) {
            if staff.contains(&target) {
                by_builder.push(target);
            }
        }
    }
    let by_builder = single(dedup(by_builder), "dm header status")?;
    // Anchor two: a staff role reader that returns 0 or 1 for a tag and 2 for none, called from the props builder.
    let by_reader: Vec<usize> = staff
        .iter()
        .copied()
        .filter(|&reader| {
            image.call_refs(reader).iter().any(|&site| {
                image
                    .function_start(site)
                    .is_some_and(|caller| add.contains(&caller) && invite.contains(&caller))
            }) && returns_tag_states(image, reader)
        })
        .collect();
    let by_reader = single(by_reader, "dm header status reader")?;
    if by_reader != by_builder {
        return Err(format!(
            "dm header status differs: props builder calls {by_builder:#x}, staff reader is {by_reader:#x}"
        ));
    }
    Ok(by_builder)
}

fn returns_tag_states(image: &Image, reader: usize) -> bool {
    let Some((start, end)) = image.function_bounds(reader) else {
        return false;
    };
    if end - start > 0x400 {
        return false;
    }
    let mut states = [false; 3];
    for insn in x86_code(image, start, end) {
        if insn.mnemonic() == iced_x86::Mnemonic::Xor
            && insn.op0_kind() == iced_x86::OpKind::Register
            && insn.op0_register() == iced_x86::Register::EAX
            && insn.op1_kind() == iced_x86::OpKind::Register
            && insn.op1_register() == iced_x86::Register::EAX
        {
            states[0] = true;
        }
        if insn.mnemonic() == iced_x86::Mnemonic::Mov
            && insn.op0_kind() == iced_x86::OpKind::Register
            && insn.op0_register() == iced_x86::Register::AL
            && insn.op1_kind() == iced_x86::OpKind::Immediate8
            && insn.immediate8() <= 2
        {
            states[usize::from(insn.immediate8())] = true;
        }
    }
    states.into_iter().all(|seen| seen)
}

fn status_site(image: &Image, status: usize) -> Result<usize, String> {
    let builder = props_builder(image, status)?;
    let Some((_, end)) = image.function_bounds(builder) else {
        return Err("dm header props builder has no bounds".to_owned());
    };
    single(
        calls_in(image, builder, end)
            .into_iter()
            .filter(|&(_, callee)| callee == status)
            .map(|(site, _)| site)
            .collect(),
        "dm header status call",
    )
}

fn channel_check(image: &Image, view: usize) -> Result<(usize, usize), String> {
    let Some((start, end)) = image.function_bounds(view) else {
        return Err("dm header view has no bounds".to_owned());
    };
    let insns = x86_code(image, start, end);
    let checks: Vec<usize> = insns
        .iter()
        .enumerate()
        .filter(|(_, insn)| {
            insn.mnemonic() == iced_x86::Mnemonic::Cmp
                && insn.op0_kind() == iced_x86::OpKind::Memory
                && insn.memory_displacement64() == 0
                && insn.memory_index() == iced_x86::Register::None
                && insn.memory_base() != iced_x86::Register::RSP
                && insn.memory_base() != iced_x86::Register::RBP
                && insn.op1_kind() != iced_x86::OpKind::Register
                && insn.op1_kind() != iced_x86::OpKind::Memory
                && insn.immediate(1) == 1
        })
        .map(|(at, _)| at)
        .collect();
    let at = single(checks, "dm header channel check")?;
    let reset = insns[..at]
        .iter()
        .rev()
        .find(|insn| insn.is_call_near())
        .ok_or("dm header channel check has no call before it")?;
    let mov = insns[at + 1..]
        .iter()
        .take(6)
        .find(|insn| {
            insn.mnemonic() == iced_x86::Mnemonic::Mov
                && insn.op0_kind() == iced_x86::OpKind::Register
                && insn.op1_kind() == iced_x86::OpKind::Memory
                && insn.memory_displacement64() == 8
                && insn.memory_index() == iced_x86::Register::None
        })
        .ok_or("dm header channel check loads no channel")?;
    let call = insns[at + 1..]
        .iter()
        .find(|insn| {
            insn.is_call_near()
                && insn.ip() > mov.ip()
                && !insns.iter().any(|between| {
                    between.ip() > mov.ip()
                        && between.ip() < insn.ip()
                        && between.op0_kind() == iced_x86::OpKind::Register
                        && between.op0_register() == iced_x86::Register::RDX
                })
        })
        .ok_or("dm header channel check clones no channel")?;
    Ok((reset.ip() as usize, call.ip() as usize))
}

fn translate_sites(image: &Image, text: usize) -> Result<([usize; 2], usize), String> {
    let Some((start, end)) = image.function_bounds(text) else {
        return Err("dm header staff text has no bounds".to_owned());
    };
    let mut grouped: Vec<(usize, Vec<usize>)> = Vec::new();
    for (site, target) in calls_in(image, start, end) {
        match grouped.iter_mut().find(|(seen, _)| *seen == target) {
            Some((_, sites)) => sites.push(site),
            None => grouped.push((target, vec![site])),
        }
    }
    let (translate, sites) = grouped
        .into_iter()
        .find(|(_, sites)| sites.len() == 2)
        .ok_or("dm header translate calls not found")?;
    Ok(([sites[0], sites[1]], translate))
}

pub fn locate(image: &Image) -> Result<Targets, String> {
    if image.arm64 {
        return Err("arm64 not supported yet".to_owned());
    }
    let tag = tag_builder(image)?;
    let Some((_, tag_end)) = image.function_bounds(tag) else {
        return Err("dm header tag builder has no bounds".to_owned());
    };
    let view = view(image, tag)?;
    let text = staff_text(image, tag, tag_end)?;
    let status = status(image)?;
    let status_site = status_site(image, status)?;
    let (reset_site, clone_site) = channel_check(image, view)?;
    let reset = x86_code(image, reset_site, reset_site + 6)
        .first()
        .map(|insn| insn.near_branch_target() as usize)
        .ok_or("dm header reset call does not decode")?;
    let clone = x86_code(image, clone_site, clone_site + 6)
        .first()
        .map(|insn| insn.near_branch_target() as usize)
        .ok_or("dm header channel call does not decode")?;
    let (text_sites, translate) = translate_sites(image, text)?;
    let tag_site = single(
        image
            .call_refs(tag)
            .into_iter()
            .filter(|&site| image.function_start(site) == Some(view))
            .collect(),
        "dm header tag call",
    )?;
    Ok(Targets {
        status,
        status_site,
        reset,
        reset_site,
        clone,
        clone_site,
        tag,
        tag_site,
        translate,
        text_sites,
    })
}

fn label_for(recipient: u64) -> Option<&'static str> {
    TEAM.try_read()
        .ok()?
        .iter()
        .find(|(id, _)| *id == recipient)
        .map(|(_, label)| *label)
}

fn label_hash(label: &str) -> u64 {
    HASH_BASE ^ (fnv1a_64(FNV1A_64_OFFSET, label.as_bytes()) & 0xFFFF_FFFF)
}

// Builds whose elements the loader does not know keep Discord's own tag.
fn active() -> bool {
    READY.load(Ordering::Acquire) && crate::components::gpui::is_ready()
}

extern "C-unwind" fn status_detour(store: usize, channel: u64) -> u8 {
    let original: StatusFn = unsafe { std::mem::transmute(STATUS.load(Ordering::Acquire)) };
    let status = original(store, channel);
    // The header takes the color of the tag from here, so a team member never gets the "Not Staff" warning.
    if active() && crate::api::state::dm_recipient_try(channel).is_some_and(|recipient| label_for(recipient).is_some())
    {
        return STAFF;
    }
    status
}

extern "C-unwind" fn reset_detour(a: usize, b: usize, c: usize) -> usize {
    CHANNEL.set(0);
    LABEL.set(None);
    let original: ResetFn = unsafe { std::mem::transmute(RESET.load(Ordering::Acquire)) };
    original(a, b, c)
}

extern "C-unwind" fn clone_detour(out: usize, channel: u64) -> usize {
    CHANNEL.set(channel);
    let original: CloneFn = unsafe { std::mem::transmute(CLONE.load(Ordering::Acquire)) };
    original(out, channel)
}

extern "C-unwind" fn tag_detour(out: usize, context: usize, status: u8) -> usize {
    let label = if active() {
        let channel = CHANNEL.get();
        (channel != 0)
            .then(|| crate::api::state::dm_recipient_try(channel))
            .flatten()
            .and_then(label_for)
    } else {
        None
    };
    LABEL.set(label);
    let original: TagFn = unsafe { std::mem::transmute(TAG.load(Ordering::Acquire)) };
    let result = original(out, context, if label.is_some() { STAFF } else { status });
    LABEL.set(None);
    result
}

extern "C-unwind" fn translate_detour(
    out: usize,
    key: *const u8,
    len: usize,
    hash: u64,
    default: *const Untranslated,
) -> usize {
    let original: TranslateFn = unsafe { std::mem::transmute(TRANSLATE.load(Ordering::Acquire)) };
    let Some(label) = LABEL.take() else {
        return original(out, key, len, hash, default);
    };
    let text = Untranslated {
        text: label.as_ptr(),
        len: label.len(),
        one: 1,
        zero: 0,
    };
    original(out, TAG_KEY.as_ptr(), TAG_KEY.len(), label_hash(label), &raw const text)
}

pub fn set_team(raw: &serde_json::Value) -> Result<(), String> {
    let entries = raw.as_array().map_or(&[][..], Vec::as_slice);
    if entries.len() > MOST_TEAM {
        return Err("team list is too long".to_owned());
    }
    let mut team = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or("team entry without a user id")?;
        let label = entry["label"]
            .as_str()
            .map(str::trim)
            .filter(|label| !label.is_empty() && label.len() <= MOST_LABEL)
            .ok_or("team entry without a label")?;
        let leaked: &'static str = LABELS.get(label).map_err(|_| "team label pool is full".to_owned())?;
        team.push((id, leaked));
    }
    *TEAM.write().unwrap_or_else(|error| error.into_inner()) = team;
    crate::components::gpui::redraw_workspace();
    Ok(())
}

fn hook(image: &Image, site: usize, target: usize, detour: usize, slot: &'static AtomicUsize) -> Result<(), String> {
    replace_direct_call(image, site, target, detour, || {
        slot.store(target, Ordering::Release);
        Ok(())
    })
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("dm_tag: {error}"),
    };
    for (target, arguments, what) in [
        (found.status, 2, "status"),
        (found.reset, 3, "channel reset"),
        (found.clone, 2, "channel clone"),
        (found.tag, 3, "tag builder"),
    ] {
        if let Err(refusal) = crate::utils::arguments::forwards(image, target, arguments) {
            return format!("dm_tag: {}", refusal.describe(what));
        }
    }
    let hooks: [(&str, usize, usize, usize, &AtomicUsize); 4] = [
        (
            "status",
            found.status_site,
            found.status,
            status_detour as *const () as usize,
            &STATUS,
        ),
        (
            "channel reset",
            found.reset_site,
            found.reset,
            reset_detour as *const () as usize,
            &RESET,
        ),
        (
            "channel clone",
            found.clone_site,
            found.clone,
            clone_detour as *const () as usize,
            &CLONE,
        ),
        ("tag", found.tag_site, found.tag, tag_detour as *const () as usize, &TAG),
    ];
    let mut installed = Vec::new();
    for (what, site, target, detour, slot) in hooks {
        if let Err(error) = hook(image, site, target, detour, slot) {
            return format!("dm_tag: {what} hook failed: {error}");
        }
        installed.push(what);
    }
    for site in found.text_sites {
        if let Err(error) = hook(
            image,
            site,
            found.translate,
            translate_detour as *const () as usize,
            &TRANSLATE,
        ) {
            return format!("dm_tag: text hook failed: {error}");
        }
    }
    installed.push("text");

    READY.store(true, Ordering::Release);
    natives::register("setDmTeamTag", |args| {
        set_team(&args[0])?;
        Ok(serde_json::Value::Null)
    });
    format!(
        "dm_tag: hooked {} at status {:#x}, tag {:#x}, text {:#x}",
        installed.join(", "),
        found.status - image.base,
        found.tag - image.base,
        found.translate - image.base,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_dm_header_tag_hooks() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "dm_tag");
            pins.pin("status", at(found.status));
            pins.pin("status_site", at(found.status_site));
            pins.pin("reset", at(found.reset));
            pins.pin("reset_site", at(found.reset_site));
            pins.pin("clone", at(found.clone));
            pins.pin("clone_site", at(found.clone_site));
            pins.pin("tag", at(found.tag));
            pins.pin("tag_site", at(found.tag_site));
            pins.pin("translate", at(found.translate));
            pins.list("text_sites", found.text_sites.iter().copied().map(at));
        }
    }

    #[test]
    fn labels_hash_apart() {
        assert_ne!(label_hash("Kittycord Dev"), label_hash("Kittycord Staff"));
        assert_eq!(label_hash("Kittycord Dev") >> 32, HASH_BASE >> 32);
    }
}
