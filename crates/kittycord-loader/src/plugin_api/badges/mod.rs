// Phoenix passes indirect results in x8 on arm64. The badge detours take the output pointer first.
macro_rules! sret_entry {
    ($detour:ident) => {{
        #[cfg(target_arch = "aarch64")]
        #[unsafe(naked)]
        extern "C-unwind" fn entry() {
            core::arch::naked_asm!(
                "mov x6, x5", "mov x5, x4", "mov x4, x3", "mov x3, x2",
                "mov x2, x1", "mov x1, x0", "mov x0, x8", "b {detour}",
                detour = sym $detour,
            );
        }
        #[cfg(target_arch = "x86_64")]
        let entry = $detour;
        entry as *const () as usize
    }};
}

macro_rules! sret_target {
    ($slot:ident) => {{
        #[cfg(target_arch = "aarch64")]
        {
            #[unsafe(naked)]
            extern "C-unwind" fn call() {
                core::arch::naked_asm!(
                    "mov x8, x0", "mov x0, x1", "mov x1, x2", "mov x2, x3",
                    "mov x3, x4", "mov x4, x5", "mov x5, x6",
                    crate::utils::arm64::load_trampoline!("{slot}"),
                    "br x16", slot = sym $slot,
                );
            }
            call as *const () as usize
        }
        #[cfg(target_arch = "x86_64")]
        $slot.load(Ordering::Acquire)
    }};
}

pub mod directory;
pub mod full_profile;
pub mod plugin;
pub mod recognition;
pub mod row;

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const GLOBAL_BADGES: &str = "GlobalBadges";
const CONTRIBUTOR_BADGES: &str = "ContributorBadges";
const START: u64 = 0;
const END: u64 = 1;
#[cfg(any(test, feature = "dev"))]
const MYTHIC: u64 = 5;
const ASK_AGAIN: Duration = Duration::from_secs(1);
const MOST_PROFILES: usize = 256;
const MOST_BADGES: usize = 100;
const FIELDS: &[&str] = &[
    "id",
    "description",
    "iconSrc",
    "link",
    "key",
    "name",
    "detail",
    "infoLabel",
    "largeIconSrc",
    "obtainedAt",
    "rarity",
    "style",
    "contextMenu",
];

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    EquicordDonor,
    VencordDonor,
    Contributor,
    Plugin { owner: String, key: u64, index: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProfileBadge {
    pub source: Source,
    pub value: Value,
}

impl ProfileBadge {
    pub fn text(&self, field: &str) -> Option<&str> {
        self.value[field].as_str().filter(|text| !text.is_empty())
    }
}

struct Registration {
    owner: String,
    key: u64,
    start: bool,
    // A badge with shouldShow or getBadges is answered by its plugin, per profile.
    dynamic: bool,
    badge: Value,
}

struct Answers {
    asked: Instant,
    stale: bool,
    badges: HashMap<(String, u64), Vec<Value>>,
}

#[derive(Default)]
struct Registry {
    equicord_donors: HashMap<String, Vec<ProfileBadge>>,
    vencord_donors: HashMap<String, Vec<ProfileBadge>>,
    registrations: Vec<Registration>,
    answers: HashMap<(String, String), Answers>,
}

static REGISTRY: RwLock<Option<Registry>> = RwLock::new(None);

fn with_write<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut guard = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Registry::default))
}

fn with_read<R>(f: impl FnOnce(&Registry) -> R) -> R {
    let guard = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(reg) => f(reg),
        None => f(&Registry::default()),
    }
}

#[cfg(test)]
fn parse_donors(bytes: &[u8], source: &Source) -> Option<HashMap<String, Vec<ProfileBadge>>> {
    let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(bytes) else {
        return None;
    };
    let (prefix, donor) = match source {
        Source::EquicordDonor => ("equicord", "Kittycord Donor"),
        _ => ("vencord", "Kittycord Donor"),
    };
    let donors: HashMap<_, _> = root
        .into_iter()
        .filter_map(|(user, entries)| {
            let badges: Vec<_> = entries
                .as_array()?
                .iter()
                .filter_map(|entry| Some((entry["badge"].as_str()?, entry)))
                .enumerate()
                .map(|(index, (icon, entry))| {
                    let tooltip = entry["tooltip"].as_str().unwrap_or(donor);
                    let mut value = json!({
                        "id": format!("{prefix}_donor_badge_{index}"),
                        "iconSrc": icon,
                        "description": tooltip,
                        "name": tooltip,
                        "infoLabel": if tooltip == "Kittycord Translator" { "Kittycord" } else { donor },
                        "rarity": MYTHIC,
                        "position": START,
                        "source": format!("{prefix}_donor"),
                    });
                    if !entry["2"].is_null()
                        && let Some((path, extension)) = icon.rsplit_once('.')
                    {
                        value["largeIconSrc"] = json!(format!("{path}@2x.{extension}"));
                    }
                    ProfileBadge {
                        source: source.clone(),
                        value,
                    }
                })
                .collect();
            (!badges.is_empty()).then_some((user, badges))
        })
        .collect();
    (!donors.is_empty()).then_some(donors)
}

#[cfg(test)]
pub fn ingest_equicord_donors(bytes: &[u8]) -> bool {
    let donors = parse_donors(bytes, &Source::EquicordDonor);
    let parsed = donors.is_some();
    if let Some(donors) = donors {
        with_write(|reg| reg.equicord_donors = donors);
        crate::plugin_api::badges::row::refresh();
    }
    parsed
}

#[cfg(test)]
pub fn ingest_vencord_donors(bytes: &[u8]) -> bool {
    let donors = parse_donors(bytes, &Source::VencordDonor);
    let parsed = donors.is_some();
    if let Some(donors) = donors {
        with_write(|reg| reg.vencord_donors = donors);
        crate::plugin_api::badges::row::refresh();
    }
    parsed
}

fn plugin_badge(owner: &str, badge: &Value, start: bool) -> Value {
    let mut value = json!({});
    for &field in FIELDS {
        if !badge[field].is_null() {
            value[field] = badge[field].clone();
        }
    }
    value["owner"] = json!(owner);
    value["source"] = json!("plugin");
    value["position"] = json!(if start { START } else { END });
    value
}

pub fn register(owner: &str, payload: &Value) -> Result<(), String> {
    let key = payload["key"].as_u64().ok_or("a badge needs a key")?;
    let badge = &payload["badge"];
    if badge["id"].as_str().is_none_or(|id| id.trim().is_empty()) {
        return Err("badge.id is required".to_owned());
    }
    let start = badge["position"].as_u64() == Some(START);
    with_write(|reg| {
        reg.registrations.push(Registration {
            owner: owner.to_owned(),
            key,
            start,
            dynamic: payload["dynamic"] == true,
            badge: plugin_badge(owner, badge, start),
        });
        for answers in reg.answers.values_mut() {
            answers.stale = true;
        }
    });
    crate::plugin_api::badges::row::refresh();
    Ok(())
}

pub fn unregister(owner: &str, key: u64) -> bool {
    let removed = with_write(|reg| {
        let before = reg.registrations.len();
        reg.registrations
            .retain(|entry| entry.owner != owner || entry.key != key);
        for answers in reg.answers.values_mut() {
            answers.badges.remove(&(owner.to_owned(), key));
        }
        reg.registrations.len() != before
    });
    if removed {
        crate::plugin_api::badges::row::refresh();
    }
    removed
}

pub fn clear_owner(owner: &str) {
    let removed = with_write(|reg| {
        let before = reg.registrations.len();
        reg.registrations.retain(|entry| entry.owner != owner);
        for answers in reg.answers.values_mut() {
            answers.badges.retain(|(other, _), _| other != owner);
        }
        reg.registrations.len() != before
    });
    if removed {
        crate::plugin_api::badges::row::refresh();
    }
}

pub fn answer(owner: &str, payload: &Value) {
    let (Some(user), Some(guild), Some(answered)) = (
        payload["userId"].as_str(),
        payload["guildId"].as_str(),
        payload["badges"].as_array(),
    ) else {
        return;
    };
    let changed = with_write(|reg| {
        let key = (user.to_owned(), guild.to_owned());
        if !reg.answers.contains_key(&key) && reg.answers.len() >= MOST_PROFILES {
            reg.answers.clear();
        }
        let answers = reg.answers.entry(key).or_insert_with(|| Answers {
            asked: Instant::now(),
            stale: false,
            badges: HashMap::new(),
        });
        let mut changed = false;
        for entry in answered {
            let Some(key) = entry["key"].as_u64() else {
                continue;
            };
            let Some(registration) = reg
                .registrations
                .iter()
                .find(|registration| registration.owner == owner && registration.key == key)
            else {
                continue;
            };
            let badges: Vec<_> = entry["badges"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MOST_BADGES)
                .map(|badge| plugin_badge(owner, badge, registration.start))
                .collect();
            let known = answers.badges.entry((owner.to_owned(), key)).or_default();
            if *known != badges {
                *known = badges;
                changed = true;
            }
        }
        changed
    });
    if changed {
        crate::plugin_api::badges::row::refresh();
    }
}

fn ask(user: &str, guild: &str) {
    let asks = with_read(|reg| {
        reg.registrations.iter().any(|entry| entry.dynamic)
            && reg
                .answers
                .get(&(user.to_owned(), guild.to_owned()))
                .is_none_or(|answers| answers.stale || answers.asked.elapsed() >= ASK_AGAIN)
    });
    if !asks {
        return;
    }
    with_write(|reg| {
        if reg.answers.len() >= MOST_PROFILES {
            reg.answers.clear();
        }
        let entry = reg
            .answers
            .entry((user.to_owned(), guild.to_owned()))
            .or_insert_with(|| Answers {
                asked: Instant::now(),
                stale: false,
                badges: HashMap::new(),
            });
        entry.asked = Instant::now();
        entry.stale = false;
    });
    crate::bridge::dispatch_event("equicord:badges", json!({ "userId": user, "guildId": guild }));
}

#[cfg(feature = "dev")]
fn has_user_plugin(user: u64) -> bool {
    crate::plugins::all()
        .iter()
        .any(|plugin| plugin.userplugin && plugin.authors.iter().any(|author| author.id == user))
}

// The order of Equicord's _getBadges: donors, GlobalBadges, START badges with the last registered first, END badges.
pub fn for_profile(user: &str, guild: &str) -> Vec<ProfileBadge> {
    ask(user, guild);
    with_read(|reg| {
        let answers = reg.answers.get(&(user.to_owned(), guild.to_owned()));
        let shown = |entry: &Registration| -> Vec<ProfileBadge> {
            let badges = if entry.dynamic {
                answers
                    .and_then(|answers| answers.badges.get(&(entry.owner.clone(), entry.key)))
                    .map_or(&[][..], Vec::as_slice)
            } else {
                std::slice::from_ref(&entry.badge)
            };
            badges
                .iter()
                .enumerate()
                .map(|(index, badge)| ProfileBadge {
                    source: if entry.owner == CONTRIBUTOR_BADGES {
                        Source::Contributor
                    } else {
                        Source::Plugin {
                            owner: entry.owner.clone(),
                            key: entry.key,
                            index,
                        }
                    },
                    value: badge.clone(),
                })
                .collect()
        };
        let (global, others): (Vec<_>, Vec<_>) =
            reg.registrations.iter().partition(|entry| entry.owner == GLOBAL_BADGES);
        let mut badges: Vec<ProfileBadge> = [&reg.equicord_donors, &reg.vencord_donors]
            .into_iter()
            .filter_map(|donors| donors.get(user))
            .flatten()
            .cloned()
            .collect();
        badges.extend(global.into_iter().flat_map(shown));
        badges.extend(
            others
                .iter()
                .rev()
                .filter(|entry| entry.start)
                .flat_map(|entry| shown(entry)),
        );
        #[cfg(feature = "dev")]
        if user.parse::<u64>().is_ok_and(has_user_plugin) {
            badges.push(ProfileBadge {
                source: Source::Contributor,
                value: json!({
                    "id": "user_plugin_contributor_badge",
                    "description": "User Plugin Contributor",
                    "infoLabel": "Kittycord",
                    "rarity": MYTHIC,
                    "iconSrc": "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges/contributor.png",
                    "largeIconSrc": "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges/contributor.png",
                    "position": START,
                    "source": "contributor",
                }),
            });
        }
        badges.extend(
            others
                .iter()
                .filter(|entry| !entry.start)
                .flat_map(|entry| shown(entry)),
        );
        badges.truncate(MOST_BADGES);
        badges
    })
}

pub fn get_for_user(user: &str, guild: &str) -> Value {
    for_profile(user, guild).into_iter().map(|badge| badge.value).collect()
}

pub fn list_plugin_badges() -> Value {
    with_read(|reg| reg.registrations.iter().map(|entry| entry.badge.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(user: &str) -> Vec<String> {
        for_profile(user, "")
            .iter()
            .map(|badge| badge.text("id").unwrap().to_owned())
            .collect()
    }

    fn add(owner: &str, key: u64, id: &str, position: u64, dynamic: bool) {
        let badge = json!({ "id": id, "iconSrc": "https://example.com/a.png", "position": position });
        register(owner, &json!({ "key": key, "badge": badge, "dynamic": dynamic })).unwrap();
    }

    #[test]
    fn badges_come_in_the_order_equicord_shows_them() {
        let _guard = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        ingest_equicord_donors(br#"{"848339671629299742":[{"tooltip":"Duck","badge":"https://example.com/eq.png"}]}"#);
        ingest_vencord_donors(
            br#"{"848339671629299742":[{"tooltip":"World","badge":"https://example.com/vc.gif","2":1}]}"#,
        );
        add("OrderPlugin", 1, "end", END, false);
        add("OrderPlugin", 2, "start-1", START, false);
        add("OrderPlugin", 3, "start-2", START, false);
        add(GLOBAL_BADGES, 1, "global", END, false);
        assert_eq!(
            ids("848339671629299742"),
            [
                "equicord_donor_badge_0",
                "vencord_donor_badge_0",
                "global",
                "start-2",
                "start-1",
                "end",
            ]
        );
        let donor = &for_profile("848339671629299742", "")[1];
        assert_eq!(donor.text("largeIconSrc"), Some("https://example.com/vc@2x.gif"));
        assert_eq!(donor.text("infoLabel"), Some("Kittycord Donor"));
        assert!(unregister("OrderPlugin", 1));
        assert!(!unregister("OrderPlugin", 1));
        clear_owner("OrderPlugin");
        clear_owner(GLOBAL_BADGES);
        assert_eq!(ids("1"), [""; 0]);
    }

    #[test]
    fn a_dynamic_badge_shows_once_its_plugin_answers() {
        let _guard = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        add("AnswerPlugin", 7, "asked", END, true);
        assert_eq!(ids("1"), [""; 0]);
        let badges = json!([{ "key": 7, "badges": [{ "id": "a" }, { "id": "b" }] }]);
        answer("Other", &json!({ "userId": "1", "guildId": "", "badges": badges }));
        assert_eq!(ids("1"), [""; 0]);
        answer(
            "AnswerPlugin",
            &json!({ "userId": "1", "guildId": "", "badges": badges }),
        );
        assert_eq!(ids("1"), ["a", "b"]);
        assert_eq!(ids("2"), [""; 0]);
        add("SecondAnswer", 8, "extra", END, true);
        assert!(with_read(|reg| reg
            .answers
            .get(&("1".to_owned(), String::new()))
            .is_some_and(|cached| cached.stale)));
        clear_owner("AnswerPlugin");
        clear_owner("SecondAnswer");
        assert_eq!(ids("1"), [""; 0]);
    }
}
