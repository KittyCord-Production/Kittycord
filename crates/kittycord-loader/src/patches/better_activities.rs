use std::collections::HashMap;
use std::mem::{MaybeUninit, transmute};
use std::ops::ControlFlow;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use super::force_owner_crown;
use super::locate::{follow_tail_branches, functions_referencing};
use crate::api::{SharedString, settings_model, state};
use crate::components::gpui::{self, Gpui};
use crate::utils::flow;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Operand};

const IMAGE_LIMIT: usize = 0x200;
const URL_LIMIT: usize = 512;
const ROUND: u8 = 8;
const NO_CHILD: u32 = u32::MAX;
const TWITCH: (&str, u32) = ("icons/TwitchNeutral.svg", 0x5a3e_85ff);
const DEFAULT: (&str, u32) = ("icons/UnknownGame.svg", 0x949b_a4ff);
const XBOX: &str = "https://discord.com/assets/9a15d086141be29d9fcd.png";

static NATIVE: OnceLock<Vec<Targets>> = OnceLock::new();
static APPLICATIONS: Mutex<Option<HashMap<u64, Option<String>>>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub status: usize,
    pub user_id: usize,
    pub element: usize,
    pub flex: usize,
    pub style: usize,
    pub push: usize,
    pub push_element: usize,
    pub push_icon: usize,
    pub push_image: usize,
    pub image: usize,
    pub radius: usize,
    pub image_size: usize,
    pub scale: usize,
    pub scale_key: usize,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Child([u32; 8]);

impl Child {
    pub fn text(text: SharedString) -> Child {
        let mut child = Child([1, 0, 0, 0, 0, 0, 0, 0]);
        // SAFETY: a text child is its tag, then the string eight bytes in, which ends the 32 bytes.
        unsafe { child.0.as_mut_ptr().add(2).cast::<SharedString>().write(text) };
        child
    }
}

#[repr(C)]
struct Picture([MaybeUninit<u64>; IMAGE_LIMIT / 8]);

// Every function, offset and size was read out of the member rows and the activity art, which call them with
// these arguments. An element is an owned leyline `Rc`, taken and handed back by each builder.
impl Targets {
    pub unsafe fn line(&self, gap: f32) -> usize {
        let element: extern "C-unwind" fn() -> usize = transmute(self.element);
        let flex: extern "C-unwind" fn(usize) -> usize = transmute(self.flex);
        self.styled(flex(element()), |style| {
            style.put(style.layout.align_items, 4u8);
            style.px::<2>(style.layout.gap, gap);
        })
    }

    pub unsafe fn styled(&self, mut element: usize, apply: impl FnOnce(gpui::locate::Style)) -> usize {
        let style: extern "C-unwind" fn(*mut usize) -> *mut u8 = transmute(self.style);
        if let Some(style) = Gpui::style_at(style(&mut element)) {
            apply(style);
        }
        element
    }

    pub unsafe fn push(&self, parent: usize, child: &Child) -> usize {
        let push: extern "C-unwind" fn(usize, *const Child) -> usize = transmute(self.push);
        push(parent, child)
    }

    pub unsafe fn push_element(&self, parent: usize, child: usize) -> usize {
        let push: extern "C-unwind" fn(usize, usize) -> usize = transmute(self.push_element);
        push(parent, child)
    }

    pub unsafe fn push_icon(&self, parent: usize, icon: u16, color: u32, size: f32) -> usize {
        let push: extern "C-unwind" fn(usize, *const [u32; 7]) -> usize = transmute(self.push_icon);
        push(
            parent,
            &[6, size.to_bits(), color, 0, 0, 0, 0x0100_0000 | u32::from(icon)],
        )
    }

    pub unsafe fn push_picture(&self, parent: usize, url: SharedString, size: f32) -> usize {
        let image: extern "C-unwind" fn(*const SharedString, f32, u8) -> Picture = transmute(self.image);
        let radius: extern "C-unwind" fn(*mut Picture, u8) -> Picture = transmute(self.radius);
        let push: extern "C-unwind" fn(usize, *mut Picture) -> usize = transmute(self.push_image);
        push(parent, &mut radius(&mut image(&url, size, 0), ROUND))
    }

    pub unsafe fn scale(&self) -> f32 {
        let scale: extern "C-unwind" fn(usize) -> f32 = transmute(self.scale);
        scale(self.scale_key)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Icon {
    Picture(String),
    Native(&'static str, u32),
}

// The places where a frame slot that was filled from the props is compared with -1, with the slot's props offset.
// The slot is filled with a vector copy, or two word copies on macOS x64, so it holds a load through a pointer.
fn options(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare {
            lhs,
            rhs: Operand::Imm(-1 | 0xffff_ffff),
        } = insn.op
            && let flow::Value::Loaded {
                offset: offset @ 0..,
                size: 8 | 16,
                ..
            } = state.operand(lhs)
        {
            found.push((insn.at, offset as usize));
        }
        ControlFlow::Continue(())
    });
    found
}

fn status_line(image: &Image, row: usize) -> Result<Targets, String> {
    let what = |text: &str| format!("member row {:#x}: {text}", row - image.base);
    let (start, end) = image.function_bounds(row).ok_or_else(|| what("no bounds"))?;
    let mut found = Vec::new();
    for (site, status) in options(image, start, end) {
        let after = image.branches(site, end.min(site + 0x300), Callees::CALLS);
        let Some(
            &[
                (_, element),
                _,
                (_, width),
                (_, flex),
                _,
                (_, line),
                (_, push_element),
                (_, again),
                (_, width2),
                (overflow, _),
                (scaled, scale),
                _,
                (_, inner),
                (_, push),
                (_, line2),
                (_, outer),
                (_, outer2),
            ],
        ) = after.first_chunk::<17>()
        else {
            continue;
        };
        if [again, inner] != [element; 2]
            || [outer, outer2] != [push_element; 2]
            || width != width2
            || line != line2
            || push == push_element
        {
            continue;
        }
        let keys = flow::addresses(image, overflow, scaled);
        let [(_, scale_key)] = keys[..] else {
            continue;
        };
        let style = image.callees(flex, Callees::CALLS).first().copied();
        let Some(style) = style.filter(|_| image.callees(width, Callees::CALLS).first().copied() == style) else {
            continue;
        };
        found.push(Targets {
            status,
            user_id: 0,
            element,
            flex,
            style,
            push,
            push_element,
            push_icon: 0,
            push_image: 0,
            image: 0,
            radius: 0,
            image_size: 0,
            scale: follow_tail_branches(image, scale),
            scale_key,
        });
    }
    match found[..] {
        [one] => Ok(one),
        _ => Err(what(&format!("status line not unique ({} matches)", found.len()))),
    }
}

fn artwork(image: &Image, targets: &mut Targets, unknown_game: u16) -> Result<(), String> {
    let pushes = image.callees(targets.push, Callees::CALLS);
    let pushes = pushes.first_chunk::<2>().ok_or("child push has no callees")?;
    // Newer builds may turn the argument into a child in a call of its own first.
    let pushes_child = |callees: &[usize]| callees.windows(2).take(2).any(|pair| pair == pushes);
    if !pushes_child(&image.callees(targets.push_element, Callees::CALLS)) {
        return Err("the element push does not match the child push".to_owned());
    }
    let word = u64::from(0x0100_0000 | u32::from(unknown_game));
    let mut found = Vec::new();
    for art in functions_referencing(image, b"member-activity-popout-art") {
        let Some((start, end)) = image.function_bounds(art) else {
            continue;
        };
        let sites = image.branches(start, end, Callees::CALLS);
        let is_word = |value| value == word || value == word << 32;
        let mut icon_at = None;
        let mut takes_value = Vec::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            let made = match insn.op {
                Op::Call(_) => {
                    if let flow::Value::Constant(_) = state.argument(1) {
                        takes_value.push(insn.at);
                    }
                    // Newer builds pass the icon id and its kind to a constructor.
                    state.argument(0) == flow::Value::Constant(u64::from(unknown_game))
                        && state.argument(1) == flow::Value::Constant(6)
                }
                Op::Immediate { dst, .. } | Op::Insert { dst, .. } => {
                    let mut after = state.clone();
                    after.step(image, insn);
                    matches!(after.value(dst), flow::Value::Constant(value) if is_word(value))
                }
                Op::Store {
                    src: Operand::Imm(value),
                    ..
                } => is_word(value as u64),
                _ => false,
            };
            if made {
                icon_at.get_or_insert(insn.at);
            }
            ControlFlow::Continue(())
        });
        let Some(push_icon) = icon_at.and_then(|at| {
            let mut after = sites.iter().filter(|(site, _)| *site >= at).take(4).map(|&(_, f)| f);
            after.find(|&f| pushes_child(&image.callees(f, Callees::CALLS)))
        }) else {
            continue;
        };
        for (i, &(_, push_image)) in sites.iter().enumerate() {
            let [boxed, rest @ ..] = &image.callees(push_image, Callees::CALLS)[..] else {
                continue;
            };
            if pushes.contains(boxed) || !pushes_child(rest) {
                continue;
            }
            let copies = image.callees(*boxed, Callees::CALLS);
            // Both take a value in w1, a setter that takes only the picture can follow them.
            let mut before = sites[..i]
                .windows(2)
                .rev()
                .filter(|pair| !image.arm64 || takes_value.contains(&pair[1].0))
                .map(|pair| pair[1].1)
                .filter(|f| !copies.contains(f));
            let (Some(radius), Some(new)) = (before.next(), before.next()) else {
                continue;
            };
            let Some((start, end)) = image.function_bounds(*boxed) else {
                continue;
            };
            let allocated = ops::code(image, start, end)
                .into_iter()
                .filter_map(|insn| match insn.op {
                    Op::Immediate { dst, value } if dst.0 < 32 && value < 0x1000 => Some(value as usize),
                    _ => None,
                })
                .max();
            let Some(size) = allocated.and_then(|size| size.checked_sub(0x10)) else {
                continue;
            };
            if size <= IMAGE_LIMIT && image.callees(radius, Callees::CALLS).iter().all(|f| copies.contains(f)) {
                found.push((push_icon, push_image, new, radius, size));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let [(push_icon, push_image, new, radius, size)] = found[..] else {
        return Err(format!("activity art not unique ({} matches)", found.len()));
    };
    targets.push_icon = push_icon;
    targets.push_image = push_image;
    targets.image = new;
    targets.radius = radius;
    targets.image_size = size;
    Ok(())
}

// One per member row builder, in the order `force_owner_crown` hooks them.
pub(crate) fn locate_element_builders(image: &Image) -> Result<(usize, usize), String> {
    let builders: Vec<_> = force_owner_crown::member_row_calls(image)?
        .into_iter()
        .filter_map(|(row, _)| status_line(image, row).ok())
        .collect();
    let first = builders.first().ok_or("Leyline Box constructor missing")?;
    // The compiler can emit a separate constructor at each member row.
    // Every row must still pass its boxes to the same child builder.
    if builders.iter().any(|line| line.push != first.push) {
        return Err("the member rows disagree on the Leyline child builder".to_owned());
    }
    use crate::utils::arguments::forwards_leaf;
    forwards_leaf(image, first.push, 2).map_err(|error| error.describe("Leyline child builder"))?;
    let element = builders
        .iter()
        .map(|line| line.element)
        .find(|&target| forwards_leaf(image, target, 0).is_ok())
        .ok_or("Leyline Box constructor ABI could not be verified")?;
    Ok((element, first.push))
}

pub fn locate(image: &Image) -> Result<Vec<Targets>, String> {
    let rows = force_owner_crown::locate(image)?.rows;
    let mut lines = Vec::new();
    for row in &rows {
        lines.push(Targets {
            user_id: row.user_id,
            ..status_line(image, row.at)?
        });
    }
    let mut targets = *lines.first().ok_or("no member rows")?;
    for &line in &lines {
        let same = Targets {
            status: targets.status,
            user_id: targets.user_id,
            element: targets.element,
            scale_key: targets.scale_key,
            ..line
        };
        if same != targets {
            return Err("the member rows disagree on the status line".to_owned());
        }
    }
    let unknown_game = gpui::locate::icon_names(image, "icons/Settings.svg")?
        .into_iter()
        .find(|(name, _)| name == DEFAULT.0)
        .ok_or("no icon for an unknown game")?
        .1;
    artwork(image, &mut targets, unknown_game)?;
    Ok(lines
        .into_iter()
        .map(|line| Targets {
            status: line.status,
            user_id: line.user_id,
            ..targets
        })
        .collect())
}

fn application_icon(id: u64) -> Option<String> {
    let mut known = APPLICATIONS.lock().unwrap_or_else(|err| err.into_inner());
    let known = known.get_or_insert_default();
    if let Some(icon) = known.get(&id) {
        return icon.clone();
    }
    known.insert(id, None);
    let request = json!({ "method": "GET", "path": format!("/applications/{id}/rpc") });
    std::thread::spawn(move || {
        crate::api::rest::send(&request.to_string(), move |response| {
            let icon = response
                .ok()
                .filter(|response| response.status == 200)
                .and_then(|response| serde_json::from_str::<Value>(&response.text).ok())
                .and_then(|application| application["icon"].as_str().map(str::to_owned));
            if icon.is_none() {
                return;
            }
            if let Some(known) = APPLICATIONS.lock().unwrap_or_else(|err| err.into_inner()).as_mut() {
                known.insert(id, icon);
            }
            #[cfg(any(windows, target_os = "macos"))]
            let _ = crate::plugin_api::notifications::on_app(Gpui::notify_current_view);
        });
    });
    None
}

fn picture(activity: &Value, gifs: bool, lookup: impl Fn(u64) -> Option<String>) -> Option<String> {
    let application = activity["application_id"]
        .as_str()
        .and_then(|id| id.parse::<u64>().ok());
    let xbox = activity["platform"].as_str() == Some("xbox");
    if application.is_none()
        && activity["platform"].as_str().is_none_or(str::is_empty)
        && !activity["id"].as_str().is_some_and(|id| id.starts_with("spotify:"))
    {
        return None;
    }
    if !activity["assets"].is_object() {
        let icon = application.and_then(|id| Some((id, lookup(id)?)));
        return match icon {
            Some((id, icon)) => Some(format!("https://cdn.discordapp.com/app-icons/{id}/{icon}.png")),
            None => xbox.then(|| XBOX.to_owned()),
        };
    }
    let image = ["large_image", "small_image"]
        .iter()
        .find_map(|key| activity["assets"][key].as_str().filter(|image| !image.is_empty()))?;
    if image.starts_with("mp:") {
        let url = format!("https://media.discordapp.net/{}", image.replacen("mp:", "", 1));
        return (gifs || !url.ends_with(".gif")).then_some(url);
    }
    if image.starts_with("spotify:") {
        return Some(format!("https://i.scdn.co/image/{}", image.split(':').nth(1)?));
    }
    Some(format!(
        "https://cdn.discordapp.com/app-assets/{}/{image}.png",
        application?
    ))
}

fn icons(activities: &[Value], gifs: bool, special_first: bool, lookup: impl Fn(u64) -> Option<String>) -> Vec<Icon> {
    let mut icons = Vec::new();
    for activity in activities {
        if let Some(url) = picture(activity, gifs, &lookup).filter(|url| url.len() <= URL_LIMIT) {
            let icon = Icon::Picture(url);
            if !icons.contains(&icon) {
                icons.push(icon);
            }
        }
    }
    if let Some(index) = activities.iter().position(|a| a["name"].as_str() == Some("Twitch")) {
        let at = if special_first { 0 } else { index.min(icons.len()) };
        icons.insert(at, Icon::Native(TWITCH.0, TWITCH.1));
    }
    if icons.is_empty() && activities.iter().any(|a| a["type"].as_u64() != Some(4)) {
        icons.push(Icon::Native(DEFAULT.0, DEFAULT.1));
    }
    icons
}

unsafe fn draw(native: &Targets, status: *mut Child, icons: &[Icon], hide_text: bool, size: f32) {
    // SAFETY: the caller checked that `status` holds a child, which the new line takes over.
    unsafe {
        let element: extern "C-unwind" fn() -> usize = transmute(native.element);
        let scale = native.scale();

        let mut list = native.styled(native.line(3.0), |style| style.flex_shrink(0.0));
        for icon in icons {
            list = match icon {
                Icon::Picture(url) => native.push_picture(list, SharedString::owned(url), size * scale),
                Icon::Native(name, color) => {
                    let Some(id) = Gpui::icon_id(name) else {
                        continue;
                    };
                    let size = if *name == DEFAULT.0 { 16.0 } else { size } * scale;
                    native.push_icon(list, id, *color, size)
                }
            };
        }

        let text = native.styled(native.push(element(), &*status), |style| {
            style.px::<1>(style.layout.min_size, 0.0);
            style.put(style.layout.overflow, [2u8; 2]);
            if hide_text {
                style.px::<1>(style.layout.max_size, 0.0);
            }
        });
        let gap = if hide_text { 0.0 } else { 5.0 };
        let line = native.styled(native.line(gap), |style| style.px::<1>(style.layout.min_size, 0.0));
        let line = native.push_element(native.push_element(line, text), list);
        status.write(Child([0, 0, line as u32, (line >> 32) as u32, 0, 0, 0, 0]));
    }
}

pub(super) unsafe fn decorate(props: *mut u8, row: usize) {
    let Some(native) = NATIVE.get().and_then(|rows| rows.get(row)).filter(|_| !props.is_null()) else {
        return;
    };
    let on = |name: &str, default| settings_model::get_or(&format!("plugins.BetterActivities.{name}"), default);
    if !on("enabled", false) || !on("memberList", true) || !gpui::is_ready() {
        return;
    }
    // SAFETY: the status option and the user id offsets were read out of the row builders.
    let (status, user) = unsafe {
        (
            props.add(native.status).cast::<Child>(),
            props.add(native.user_id).cast::<u64>().read_unaligned(),
        )
    };
    // SAFETY: as above, the option's tag comes first.
    if unsafe { (*status).0[0] } == NO_CHILD {
        return;
    }
    let activities = state::activities(user);
    let icons = icons(
        &activities,
        on("renderGifs", true),
        on("specialFirst", true),
        application_icon,
    );
    if icons.is_empty() {
        return;
    }
    let hide_text = on("removeGameActivityStatus", false) && !activities.iter().any(|a| a["type"].as_u64() == Some(4));
    let size = settings_model::value("plugins.BetterActivities.iconSize")
        .and_then(|size| size.as_f64())
        .unwrap_or(15.0)
        .clamp(1.0, 64.0) as f32;
    // SAFETY: `status` is a live child in the caller's props, which the row builder takes over.
    unsafe { draw(native, status, &icons, hide_text, size) };
}

pub fn native() -> Option<&'static Targets> {
    NATIVE.get()?.first()
}

pub fn install(image: &Image) -> String {
    match locate(image) {
        Ok(targets) => {
            let status = targets[0].status;
            let _ = NATIVE.set(targets);
            format!("BetterActivities: icons on, member status at {status:#x}")
        }
        Err(err) => format!("BetterActivities: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_status_line_and_the_activity_art() {
        use crate::utils::pins::{Address, Offset, Pins, Size};
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let rows = locate(&image).expect(variable);
            let targets = rows[0];
            let mut pins = Pins::open(&image, "better_activities");
            if let Some(popout) = rows.iter().find(|row| row.status != targets.status) {
                pins.pin("popout.status_offset", Offset(popout.status));
            }
            pins.pin("status_offset", Offset(targets.status));
            pins.pin("image_size", Size(targets.image_size));
            for (name, address) in [
                ("element", targets.element),
                ("flex", targets.flex),
                ("style", targets.style),
                ("push", targets.push),
                ("push_element", targets.push_element),
                ("push_icon", targets.push_icon),
                ("push_image", targets.push_image),
                ("image", targets.image),
                ("radius", targets.radius),
                ("scale", targets.scale),
                ("scale_key", targets.scale_key),
            ] {
                pins.pin(name, Address(address - image.base));
            }
        }
    }

    fn drawn(activities: Value, gifs: bool, special_first: bool) -> Vec<Icon> {
        icons(activities.as_array().unwrap(), gifs, special_first, |id| {
            (id == 7).then(|| "hash".to_owned())
        })
    }

    #[test]
    fn each_activity_shows_its_own_art_once() {
        let game = json!({ "name": "Game", "type": 0, "application_id": "5", "assets": { "large_image": "art", "small_image": "small" } });
        let shown = drawn(
            json!([
                { "name": "Custom Status", "type": 4, "state": "hi" },
                game,
                game,
                { "name": "Spotify", "type": 2, "id": "spotify:1", "assets": { "large_image": "spotify:cover" } },
                { "name": "Proxied", "type": 0, "application_id": "6", "assets": { "small_image": "mp:external/a.gif" } },
                { "name": "Icon", "type": 0, "application_id": "7" },
                { "name": "Xbox game", "type": 0, "platform": "xbox" },
            ]),
            true,
            true,
        );
        let expected = [
            "https://cdn.discordapp.com/app-assets/5/art.png",
            "https://i.scdn.co/image/cover",
            "https://media.discordapp.net/external/a.gif",
            "https://cdn.discordapp.com/app-icons/7/hash.png",
            XBOX,
        ];
        assert_eq!(shown, expected.map(|url| Icon::Picture(url.to_owned())));
    }

    #[test]
    fn activities_without_art_show_the_default_icon_and_a_custom_status_shows_none() {
        let default = [Icon::Native(DEFAULT.0, DEFAULT.1)];
        assert_eq!(drawn(json!([{ "name": "Game", "type": 0 }]), true, true), default);
        let unknown = json!([{ "name": "Game", "type": 0, "application_id": "8" }]);
        assert_eq!(drawn(unknown, true, true), default);
        let gif =
            json!([{ "name": "Game", "type": 0, "application_id": "8", "assets": { "large_image": "mp:a.gif" } }]);
        assert_eq!(drawn(gif, false, true), default);
        assert_eq!(drawn(json!([{ "name": "Custom Status", "type": 4 }]), true, true), []);
        assert_eq!(drawn(json!([]), true, true), []);
    }

    #[test]
    fn twitch_comes_first_only_when_asked() {
        let activities = json!([
            { "name": "Game", "type": 0, "application_id": "5", "assets": { "large_image": "art" } },
            { "name": "Twitch", "type": 1 },
        ]);
        let twitch = Icon::Native(TWITCH.0, TWITCH.1);
        assert_eq!(drawn(activities.clone(), true, true)[0], twitch);
        assert_eq!(drawn(activities, true, false)[1], twitch);
    }
}
