use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tweak {
    ComposerGift,
    DmCall,
    NoF1,
    NoAnimationMessageFade,
    SpotifyKeepPlayingInVoice,
    SpotifyKeepActivityWhenIdle,
    StayAfterForward,
    CollapseChannels,
    DmNitro,
    DmShop,
    DmQuests,
    ComposerVoice,
    SuperReactions,
    KeepDmCalls,
    NoAfkMove,
}

impl Tweak {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "composer.gift" => Some(Self::ComposerGift),
            "dm.call" => Some(Self::DmCall),
            "no-f1" => Some(Self::NoF1),
            "no-animation-message-fade" => Some(Self::NoAnimationMessageFade),
            "spotify-keep-playing-in-voice" => Some(Self::SpotifyKeepPlayingInVoice),
            "spotify-keep-activity-when-idle" => Some(Self::SpotifyKeepActivityWhenIdle),
            "stay-after-forward" => Some(Self::StayAfterForward),
            "collapse-channels" => Some(Self::CollapseChannels),
            "dm.nitro" => Some(Self::DmNitro),
            "dm.shop" => Some(Self::DmShop),
            "dm.quests" => Some(Self::DmQuests),
            "Record Voice Message" => Some(Self::ComposerVoice),
            "super-reactions" => Some(Self::SuperReactions),
            "keep-dm-calls" => Some(Self::KeepDmCalls),
            "no-afk-move" => Some(Self::NoAfkMove),
            _ => None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn name(self) -> &'static str {
        match self {
            Self::ComposerGift => "composer.gift",
            Self::DmCall => "dm.call",
            Self::NoF1 => "no-f1",
            Self::NoAnimationMessageFade => "no-animation-message-fade",
            Self::SpotifyKeepPlayingInVoice => "spotify-keep-playing-in-voice",
            Self::SpotifyKeepActivityWhenIdle => "spotify-keep-activity-when-idle",
            Self::StayAfterForward => "stay-after-forward",
            Self::CollapseChannels => "collapse-channels",
            Self::DmNitro => "dm.nitro",
            Self::DmShop => "dm.shop",
            Self::DmQuests => "dm.quests",
            Self::ComposerVoice => "Record Voice Message",
            Self::SuperReactions => "super-reactions",
            Self::KeepDmCalls => "keep-dm-calls",
            Self::NoAfkMove => "no-afk-move",
        }
    }

    fn available(self) -> bool {
        match self {
            Self::ComposerGift => crate::patches::composer_gift::ready(),
            Self::DmCall => crate::patches::call_buttons::ready(),
            Self::NoF1 => crate::patches::middle_click_tweaks::no_f1_ready(),
            Self::NoAnimationMessageFade => crate::patches::message_fade::ready(),
            Self::SpotifyKeepPlayingInVoice => crate::patches::spotify::ready_auto_pause(),
            Self::SpotifyKeepActivityWhenIdle => crate::patches::spotify::ready_idle(),
            Self::StayAfterForward => crate::patches::forward::ready(),
            Self::CollapseChannels => crate::patches::sidebar::ready(),
            Self::DmNitro | Self::DmShop | Self::DmQuests | Self::ComposerVoice => crate::patches::div_id::ready(),
            Self::SuperReactions => crate::patches::super_reactions::ready(),
            Self::KeepDmCalls => crate::patches::disable_call_idle::ready(),
            Self::NoAfkMove => crate::patches::guild_afk::ready(),
        }
    }

    pub fn active(self) -> bool {
        ACTIVE[self as usize].load(Ordering::Acquire)
    }

    fn apply(self, on: bool) {
        match self {
            Self::ComposerGift => crate::patches::composer_gift::set(on),
            Self::SpotifyKeepPlayingInVoice => crate::patches::spotify::set_auto_pause(on),
            Self::SpotifyKeepActivityWhenIdle => crate::patches::spotify::set_idle(on),
            Self::StayAfterForward => crate::patches::forward::set(on),
            Self::CollapseChannels => crate::patches::sidebar::set(on),
            Self::DmNitro | Self::DmShop | Self::DmQuests | Self::ComposerVoice => crate::patches::div_id::refresh(),
            Self::SuperReactions => crate::patches::super_reactions::set(on),
            Self::DmCall | Self::NoF1 | Self::NoAnimationMessageFade | Self::KeepDmCalls | Self::NoAfkMove => {}
        }
    }
}

const COUNT: usize = 15;
static ACTIVE: [AtomicBool; COUNT] = [const { AtomicBool::new(false) }; COUNT];

#[derive(Default)]
struct Holds {
    held: BTreeMap<Tweak, BTreeSet<String>>,
}

impl Holds {
    fn effective(&self, tweak: Tweak) -> bool {
        self.held.get(&tweak).is_some_and(|owners| !owners.is_empty())
    }

    fn update(&mut self, owner: &str, tweak: Tweak, on: bool) -> Option<bool> {
        let before = self.effective(tweak);
        let owners = self.held.entry(tweak).or_default();
        if on {
            owners.insert(owner.to_owned());
        } else {
            owners.remove(owner);
        }
        let after = !owners.is_empty();
        (before != after).then_some(after)
    }

    fn clear_owner(&mut self, owner: &str) -> Vec<(Tweak, bool)> {
        let mut changed = Vec::new();
        self.held.retain(|&tweak, owners| {
            let before = !owners.is_empty();
            owners.remove(owner);
            let after = !owners.is_empty();
            if before != after {
                changed.push((tweak, after));
            }
            after
        });
        changed
    }
}

static HOLDS: Mutex<Holds> = Mutex::new(Holds { held: BTreeMap::new() });
static QUICK: Mutex<Vec<(String, u8)>> = Mutex::new(Vec::new());

fn quick_count(name: &str) -> Option<u8> {
    let count = name.strip_prefix("quick-reactions-")?.parse::<u8>().ok()?;
    (1..=crate::patches::quick_reactions::MOST)
        .contains(&count)
        .then_some(count)
}

pub fn set(owner: &str, name: &str, on: bool) -> bool {
    if let Some(count) = quick_count(name) {
        if !crate::patches::quick_reactions::ready() {
            return false;
        }
        let mut held = QUICK.lock().unwrap_or_else(PoisonError::into_inner);
        let before = held.last().map(|&(_, count)| count);
        if on {
            held.retain(|(known, _)| known != owner);
            held.push((owner.to_owned(), count));
        } else {
            held.retain(|(known, held)| !(known == owner && *held == count));
        }
        let after = held.last().map(|&(_, count)| count);
        drop(held);
        if before != after {
            crate::patches::quick_reactions::set(after);
        }
        return true;
    }
    let Some(tweak) = Tweak::parse(name) else {
        return false;
    };
    if !tweak.available() {
        return false;
    }
    let change = HOLDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update(owner, tweak, on);
    if let Some(effective) = change {
        ACTIVE[tweak as usize].store(effective, Ordering::Release);
        tweak.apply(effective);
    }
    true
}

pub fn unset(owner: &str, name: &str) {
    if let Some(count) = quick_count(name) {
        let mut held = QUICK.lock().unwrap_or_else(PoisonError::into_inner);
        let before = held.last().map(|&(_, held)| held);
        held.retain(|(known, held)| !(known == owner && *held == count));
        let after = held.last().map(|&(_, held)| held);
        drop(held);
        if before != after {
            crate::patches::quick_reactions::set(after);
        }
        return;
    }
    let Some(tweak) = Tweak::parse(name) else {
        return;
    };
    let change = HOLDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update(owner, tweak, false);
    if let Some(effective) = change {
        ACTIVE[tweak as usize].store(effective, Ordering::Release);
        tweak.apply(effective);
    }
}

pub fn clear_owner(owner: &str) {
    let changes = HOLDS.lock().unwrap_or_else(PoisonError::into_inner).clear_owner(owner);
    for (tweak, effective) in changes {
        ACTIVE[tweak as usize].store(effective, Ordering::Release);
        tweak.apply(effective);
    }
    let (before, after) = {
        let mut held = QUICK.lock().unwrap_or_else(PoisonError::into_inner);
        let before = held.last().map(|&(_, count)| count);
        held.retain(|(known, _)| known != owner);
        (before, held.last().map(|&(_, count)| count))
    };
    if before != after {
        crate::patches::quick_reactions::set(after);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tweak_stays_on_while_any_plugin_holds_it() {
        let mut holds = Holds::default();
        assert_eq!(holds.update("A", Tweak::DmCall, true), Some(true));
        assert_eq!(holds.update("B", Tweak::DmCall, true), None);
        assert!(holds.effective(Tweak::DmCall));
    }

    #[test]
    fn releasing_one_plugin_keeps_another_plugins_hold() {
        let mut holds = Holds::default();
        holds.update("A", Tweak::DmCall, true);
        holds.update("B", Tweak::DmCall, true);
        assert_eq!(holds.update("A", Tweak::DmCall, false), None);
        assert!(holds.effective(Tweak::DmCall));
        assert_eq!(holds.update("B", Tweak::DmCall, false), Some(false));
        assert!(!holds.effective(Tweak::DmCall));
    }

    #[test]
    fn clearing_an_owner_drops_all_its_holds() {
        let mut holds = Holds::default();
        holds.update("A", Tweak::DmCall, true);
        holds.update("B", Tweak::DmCall, true);
        assert_eq!(holds.clear_owner("A"), Vec::new());
        assert!(holds.effective(Tweak::DmCall));
        assert_eq!(holds.clear_owner("B"), vec![(Tweak::DmCall, false)]);
        assert!(!holds.effective(Tweak::DmCall));
        assert!(holds.clear_owner("B").is_empty());
    }

    #[test]
    fn setting_the_same_value_again_changes_nothing() {
        let mut holds = Holds::default();
        assert_eq!(holds.update("A", Tweak::DmCall, true), Some(true));
        assert_eq!(holds.update("A", Tweak::DmCall, true), None);
        assert_eq!(holds.update("A", Tweak::DmCall, false), Some(false));
        assert_eq!(holds.update("A", Tweak::DmCall, false), None);
    }

    #[test]
    fn a_boolean_false_releases_the_owners_hold() {
        let mut holds = Holds::default();
        holds.update("A", Tweak::DmCall, true);
        holds.update("A", Tweak::DmCall, false);
        assert!(!holds.effective(Tweak::DmCall));
    }

    #[test]
    fn only_known_names_parse() {
        assert_eq!(Tweak::parse("dm.call"), Some(Tweak::DmCall));
        assert_eq!(Tweak::parse("composer.gift"), Some(Tweak::ComposerGift));
        assert_eq!(Tweak::parse("no-f1"), Some(Tweak::NoF1));
        assert_eq!(
            Tweak::parse("no-animation-message-fade"),
            Some(Tweak::NoAnimationMessageFade)
        );
        assert_eq!(
            Tweak::parse("spotify-keep-playing-in-voice"),
            Some(Tweak::SpotifyKeepPlayingInVoice)
        );
        assert_eq!(
            Tweak::parse("spotify-keep-activity-when-idle"),
            Some(Tweak::SpotifyKeepActivityWhenIdle)
        );
        assert_eq!(Tweak::parse("stay-after-forward"), Some(Tweak::StayAfterForward));
        assert_eq!(Tweak::parse("collapse-channels"), Some(Tweak::CollapseChannels));
        assert_eq!(Tweak::parse("dm.nitro"), Some(Tweak::DmNitro));
        assert_eq!(Tweak::parse("dm.shop"), Some(Tweak::DmShop));
        assert_eq!(Tweak::parse("dm.quests"), Some(Tweak::DmQuests));
        assert_eq!(Tweak::parse("Record Voice Message"), Some(Tweak::ComposerVoice));
        assert_eq!(Tweak::parse("super-reactions"), Some(Tweak::SuperReactions));
        assert_eq!(Tweak::parse("keep-dm-calls"), Some(Tweak::KeepDmCalls));
        assert_eq!(Tweak::parse("no-afk-move"), Some(Tweak::NoAfkMove));
        assert_eq!(Tweak::parse("missing"), None);
        assert_eq!(quick_count("quick-reactions-1"), Some(1));
        assert_eq!(quick_count("quick-reactions-20"), Some(20));
        assert_eq!(quick_count("quick-reactions-0"), None);
        assert_eq!(quick_count("quick-reactions-21"), None);
        assert_eq!(quick_count("quick-reactions-x"), None);
        assert_eq!(Tweak::DmCall.name(), "dm.call");
    }
}
