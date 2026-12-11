//! Wasm plugins' decorators, message actions and buttons as contributions,
//! drawn where JS plugins' are. Their callbacks run in the wasm host.

use std::{
   collections::{
      HashMap,
      HashSet,
   },
   sync::{
      LazyLock,
      Mutex,
      MutexGuard,
      PoisonError,
   },
};

use base64::{
   Engine,
   engine::general_purpose::STANDARD,
};
use phoenix_runtime::{
   ButtonSpec,
   ChoiceSpec,
   Decoration,
   IconSpec,
   MenuTarget,
   MountSlot,
   UiRefusal,
   WasmAction,
   WasmDecorator,
   WasmTab,
};

use crate::patches::{
   Contribution,
   ContributionId,
   Outcome,
   Place,
   Rendered,
   TintChange,
   add,
   menu::{
      Answer,
      MenuItem,
      show,
   },
   remove,
   targets::Target,
   update,
   update_button,
   update_user,
   worker::{
      Job,
      queue,
   },
};

/// Discord's blurple, for a button that is on.
const ACTIVE: i64 = 0xFF58_65F2;

/// What a contribution stands in for, by the wasm host's id for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owned {
   Decorator(u64),
   Action(u64),
   Button(u64),
   Tab(u64),
}

static CONTRIBUTIONS: LazyLock<Mutex<HashMap<Owned, ContributionId>>> =
   LazyLock::new(Mutex::default);

fn contributions() -> MutexGuard<'static, HashMap<Owned, ContributionId>> {
   CONTRIBUTIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sheet a wasm action with children opens.
#[derive(Clone)]
struct Submenu {
   title: String,
   rows:  Vec<ChoiceSpec>,
}

/// By action id.
static SUBMENUS: LazyLock<Mutex<HashMap<u64, Submenu>>> = LazyLock::new(Mutex::default);

fn submenus() -> MutexGuard<'static, HashMap<u64, Submenu>> {
   SUBMENUS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Decorators whose text is Discord markup, which phones show as plain text.
static MARKUP: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Mutex::default);

fn markup() -> MutexGuard<'static, HashSet<u64>> {
   MARKUP.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `text` as plain text under message `id`, names and dates filled in.
fn plain_markup(text: &str, id: u64) -> String {
   use phoenix_runtime::markup;
   let parsed = markup::parse(text);
   let names = markup::names_for(&parsed, id, markup::Server::Unknown);
   let now = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
   markup::plain(&parsed, &names, &markup::Clock::local(markup::hour12()), now)
}

fn owner(contribution: ContributionId) -> Option<Owned> {
   contributions()
      .iter()
      .find(|(_, known)| **known == contribution)
      .map(|(owned, _)| *owned)
}

/// `icon` as a drawable URI. Phones draw no SVG.
pub fn uri(icon: Option<&IconSpec>) -> Option<String> {
   match icon? {
      IconSpec::Mana(name) => {
         let mut snake = String::from("res://ic_mana_");
         for (at, letter) in name.char_indices() {
            if letter.is_ascii_uppercase() && at > 0 {
               snake.push('_');
            }
            snake.push(letter.to_ascii_lowercase());
         }
         Some(snake)
      },
      IconSpec::Url(url) => Some(url.clone()),
      IconSpec::Svg(svg) => Some(format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))),
   }
}

fn stand_in(owned: Owned, contribution: Contribution) {
   contributions().insert(owned, contribution.id);
   add(contribution);
}

fn take_down(owned: Owned) {
   let id = contributions().remove(&owned);
   if let Some(id) = id {
      remove(id);
   }
}

/// Where phones draw `decoration`, if they do.
const fn decorated(decoration: Decoration) -> Option<Target> {
   match decoration {
      Decoration::MessageContent | Decoration::MessageContentMarkup => Some(Target::Content),
      Decoration::MessageHeader => Some(Target::Timestamp),
      Decoration::MemberName => Some(Target::Member),
      Decoration::AuthorName => Some(Target::Author),
      Decoration::ProfileSection => Some(Target::Profile),
      Decoration::ChannelStart
      | Decoration::ChannelEnd
      | Decoration::ServerTooltip
      | Decoration::MessageText
      | Decoration::DmHeader => None,
   }
}

pub fn decorator_added(decorator: &WasmDecorator) {
   let Some(target) = decorated(decorator.decoration) else {
      return;
   };
   if decorator.decoration == Decoration::MessageContentMarkup {
      markup().insert(decorator.id);
   }
   stand_in(Owned::Decorator(decorator.id), Contribution {
      id: ContributionId::next(),
      plugin: decorator.plugin.clone(),
      target,
      label: decorator.title.clone(),
      icon: None,
      tint: None,
      danger: false,
      priority: decorator.priority,
      conditional: false,
   });
}

pub fn decorator_removed(decorator: &WasmDecorator) {
   markup().remove(&decorator.id);
   take_down(Owned::Decorator(decorator.id));
}

pub fn redecorate(decorator: &WasmDecorator, item: Option<u64>) {
   let Some(id) = contributions()
      .get(&Owned::Decorator(decorator.id))
      .copied()
   else {
      return;
   };
   match (decorator.decoration, item) {
      (
         Decoration::MemberName | Decoration::AuthorName | Decoration::ProfileSection,
         Some(user),
      ) => {
         update_user(id, &user.to_string());
      },
      (_, item) => update(id, item.map(|message| Place::Message(message.to_string()))),
   }
}

pub fn tab_added(tab: &WasmTab) {
   stand_in(Owned::Tab(tab.id), Contribution {
      id:          ContributionId::next(),
      plugin:      tab.plugin.clone(),
      target:      Target::Tab,
      label:       tab.title.clone(),
      icon:        None,
      tint:        None,
      danger:      false,
      priority:    tab.priority,
      conditional: false,
   });
}

pub fn tab_removed(tab: &WasmTab) {
   take_down(Owned::Tab(tab.id));
}

/// Tells the wasm tab behind `contribution` it opened on `user`'s profile,
/// returning whether a wasm tab owns `contribution`.
pub fn tab_opened(contribution: ContributionId, user: &str) -> bool {
   let Some(Owned::Tab(tab)) = owner(contribution) else {
      return false;
   };
   if let Ok(user) = user.parse() {
      phoenix_runtime::wasm_tab_opened(tab, user);
   }
   true
}

/// The contribution standing in for wasm tab `tab`.
pub fn tab_contribution(tab: u64) -> Option<ContributionId> {
   contributions().get(&Owned::Tab(tab)).copied()
}

pub fn action_added(action: &WasmAction) -> Result<(), UiRefusal> {
   // Phones draw these menus too, but as sheets with no accessibility id of
   // their own and nothing in the tree naming the channel, server or person
   // they were opened on, so refuse them rather than landing them in the
   // message menu.
   if action.target != MenuTarget::Message {
      return Err(UiRefusal::NotOnThisPlatform);
   }
   if !action.children.is_empty() {
      submenus().insert(action.id, Submenu {
         title: action.row.label.clone(),
         rows:  action.children.clone(),
      });
   }
   stand_in(Owned::Action(action.id), Contribution {
      id:          ContributionId::next(),
      plugin:      action.plugin.clone(),
      target:      Target::Action,
      label:       action.row.label.clone(),
      icon:        uri(action.row.icon.as_ref()),
      tint:        None,
      danger:      action.row.danger,
      priority:    action.priority,
      conditional: action.conditional,
   });
   Ok(())
}

pub fn action_removed(action: &WasmAction) {
   submenus().remove(&action.id);
   take_down(Owned::Action(action.id));
}

pub fn mount_button(
   plugin: &str,
   slot: MountSlot,
   id: u64,
   button: &ButtonSpec,
) -> Result<(), UiRefusal> {
   let target = match slot {
      MountSlot::ComposerActions => Target::Composer,
      MountSlot::HeaderActions => Target::Header,
      MountSlot::GifPicker => Target::GifPicker,
      MountSlot::ServerList | MountSlot::AccountActions => {
         return Err(UiRefusal::NotOnThisPlatform);
      },
   };
   stand_in(Owned::Button(id), Contribution {
      id: ContributionId::next(),
      plugin: plugin.to_owned(),
      target,
      label: button.label.clone(),
      icon: uri(button.icon.as_ref()),
      tint: button.active.then_some(ACTIVE),
      danger: false,
      priority: 0,
      conditional: false,
   });
   Ok(())
}

pub fn update_mounted(id: u64, button: &ButtonSpec) {
   let Some(contribution) = contributions().get(&Owned::Button(id)).copied() else {
      return;
   };
   let tint = if button.active {
      TintChange::Set(ACTIVE)
   } else {
      TintChange::Clear
   };
   update_button(
      contribution,
      uri(button.icon.as_ref()),
      Some(button.label.clone()),
      tint,
   );
}

pub fn unmount(id: u64) {
   take_down(Owned::Button(id));
}

fn items(options: &[ChoiceSpec]) -> Vec<MenuItem> {
   options
      .iter()
      .map(|option| {
         MenuItem {
            label:  option.label.clone(),
            icon:   uri(option.icon.as_ref()),
            danger: option.danger,
         }
      })
      .collect()
}

pub fn choose(
   title: Option<&str>,
   message: Option<&str>,
   options: &[ChoiceSpec],
) -> Result<Option<u32>, UiRefusal> {
   let body = message.map(|text| {
      crate::patches::menu::SheetBody {
         text:      text.to_owned(),
         monospace: false,
         highlight: false,
      }
   });
   let picked = show(title.map(str::to_owned), body, items(options)).ok_or(UiRefusal::Failed)?;
   Ok(u32::try_from(picked).ok())
}

/// What the wasm decorator behind `contribution` draws for item `id`, or
/// `None` when a wasm decorator does not own it.
pub fn render(contribution: ContributionId, id: &str) -> Option<Outcome> {
   let Some(Owned::Decorator(decorator)) = owner(contribution) else {
      return None;
   };
   let is_markup = markup().contains(&decorator);
   let rendered = id
      .parse()
      .ok()
      .and_then(|id| Some((id, phoenix_runtime::wasm_decorate_with(decorator, id)?)))
      .map(|(id, rendered)| {
         Rendered {
            text:  if is_markup {
               plain_markup(&rendered.text(), id)
            } else {
               rendered.text()
            },
            color: rendered.color().map(i64::from),
            tint:  rendered.tint.map(i64::from),
            icons: rendered.icons().filter_map(|icon| icon.uri.clone()).collect(),
         }
      });
   Some(Outcome::Text(rendered))
}

/// Whether the wasm action behind `contribution` shows for `message`, or
/// `None` when a wasm action does not own it.
pub fn visible(contribution: ContributionId, message: Option<&str>) -> Option<Outcome> {
   let Some(Owned::Action(action)) = owner(contribution) else {
      return None;
   };
   let shown = message
      .is_some_and(|message| phoenix_runtime::wasm_action_asked(action, message).unwrap_or(false));
   Some(Outcome::Shown(shown))
}

/// Sends a press of `contribution` to its wasm owner. `false` when it has
/// none.
pub fn press(contribution: ContributionId, message: Option<&str>) -> bool {
   match owner(contribution) {
      Some(Owned::Button(id)) => phoenix_runtime::wasm_button_pressed(id),
      Some(Owned::Action(action)) => {
         let Some(message) = message else {
            return true;
         };
         let Some(submenu) = submenus().get(&action).cloned() else {
            phoenix_runtime::wasm_action_press(action, None, message);
            return true;
         };
         queue(Job::Menu {
            title:  Some(submenu.title),
            body:   None,
            items:  items(&submenu.rows),
            answer: Answer::Submenu {
               action,
               message: message.to_owned(),
            },
         });
      },
      Some(Owned::Decorator(_) | Owned::Tab(_)) | None => return false,
   }
   true
}
