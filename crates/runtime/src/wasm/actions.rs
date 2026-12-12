//! `ui.add-message-action` and `ui.choose`: wasm plugins' rows in the
//! message long-press menu, and pickers.

use std::sync::{
   Arc,
   Mutex,
   Weak,
   atomic::{
      AtomicU64,
      Ordering,
   },
};

use futures::channel::oneshot;
use serde_json::Value as Json;
use wasmtime::component::{
   Accessor,
   HasSelf,
   Resource,
};

use crate::{
   ChoiceSpec,
   Gesture,
   IconSpec,
   MenuTarget,
   PickedGif,
   TapModifiers,
   WasmAction,
   WasmGifAction,
   wasm::{
      Guest,
      bindings::{
         exports::sunbird::plugin::voice_join_handler::Verdict as VoiceVerdict,
         sunbird::plugin::ui,
      },
      entities::{
         Doc,
         Lease,
      },
      imports::{
         icon_uri,
         next_id,
         refusal,
      },
      lock,
      session::Session,
   },
};

struct Registration {
   id:      u64,
   session: Weak<Session>,
   tag:     u32,
}

static REGISTRATIONS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// A plugin's row, which it takes down when dropped.
pub struct Action(WasmAction);

impl Drop for Action {
   fn drop(&mut self) {
      lock(&REGISTRATIONS).retain(|registration| registration.id != self.0.id);
      if let Some(platform) = crate::platform() {
         platform.action_removed(&self.0);
      }
   }
}

impl ui::HostAction for Guest {
   fn drop(&mut self, action: Resource<Action>) -> wasmtime::Result<()> {
      self.table.delete(action)?;
      Ok(())
   }
}

static GIF_REGISTRATIONS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// A plugin's row in the GIF picker's menu, which it takes down when dropped.
pub struct GifAction(WasmGifAction);

impl Drop for GifAction {
   fn drop(&mut self) {
      lock(&GIF_REGISTRATIONS).retain(|registration| registration.id != self.0.id);
      if let Some(platform) = crate::platform() {
         platform.gif_action_removed(&self.0);
      }
   }
}

impl ui::HostGifAction for Guest {
   fn drop(&mut self, action: Resource<GifAction>) -> wasmtime::Result<()> {
      self.table.delete(action)?;
      Ok(())
   }
}

impl Guest {
   /// `choice` for the platform, refused when its icon is on a host the
   /// plugin has no grant for.
   fn choice(&self, choice: ui::Choice) -> Result<ChoiceSpec, ui::UiError> {
      if choice
         .icon
         .as_ref()
         .and_then(icon_uri)
         .is_some_and(|uri| !self.plugin.permissions.image(uri))
      {
         return Err(ui::UiError::Refused);
      }
      Ok(ChoiceSpec {
         label:  choice.label,
         icon:   choice.icon.map(IconSpec::from),
         danger: choice.danger,
      })
   }

   fn register_action(
      &mut self,
      tag: u32,
      target: MenuTarget,
      action: ui::MessageAction,
   ) -> Result<Resource<Action>, ui::UiError> {
      static NEXT: AtomicU64 = AtomicU64::new(1);
      let platform = crate::platform().ok_or(ui::UiError::NotOnThisPlatform)?;
      let action = WasmAction {
         id: NEXT.fetch_add(1, Ordering::Relaxed),
         plugin: self.plugin.name.clone(),
         row: self.choice(action.row)?,
         priority: action.priority,
         conditional: action.conditional,
         children: self.choices(action.children)?,
         target,
      };
      platform.action_added(&action).map_err(refusal)?;
      let Ok(resource) = self.table.push(Action(action.clone())) else {
         platform.action_removed(&action);
         return Err(ui::UiError::Failed);
      };
      lock(&REGISTRATIONS).push(Registration {
         id: action.id,
         session: self.session.clone(),
         tag,
      });
      Ok(resource)
   }

   pub(crate) fn add_action(
      &mut self,
      tag: u32,
      action: ui::MessageAction,
   ) -> Result<Resource<Action>, ui::UiError> {
      self.register_action(tag, MenuTarget::Message, action)
   }

   /// A row in one of the menus about a single thing, which only Desktop
   /// draws. It shares the message row's registry and `Action` resource.
   pub(crate) fn add_menu_row(
      &mut self,
      tag: u32,
      target: ui::MenuTarget,
      action: ui::MenuAction,
   ) -> Result<Resource<Action>, ui::UiError> {
      self.register_action(tag, from_wit(target), action)
   }

   pub(crate) fn add_gif_action(
      &mut self,
      tag: u32,
      row: ui::Choice,
   ) -> Result<Resource<GifAction>, ui::UiError> {
      let platform = crate::platform().ok_or(ui::UiError::NotOnThisPlatform)?;
      if !self.gif_handler {
         return Err(ui::UiError::Refused);
      }
      let action = WasmGifAction {
         id:     next_id(),
         plugin: self.plugin.name.clone(),
         row:    self.choice(row)?,
      };
      platform.gif_action_added(&action).map_err(refusal)?;
      lock(&GIF_REGISTRATIONS).push(Registration {
         id:      action.id,
         session: self.session.clone(),
         tag,
      });
      self
         .table
         .push(GifAction(action))
         .map_err(|_| ui::UiError::Failed)
   }

   pub(crate) fn choices(&self, options: Vec<ui::Choice>) -> Result<Vec<ChoiceSpec>, ui::UiError> {
      options
         .into_iter()
         .map(|option| self.choice(option))
         .collect()
   }
}

impl<T: Send> ui::HostWithStore<T> for HasSelf<Guest> {
   async fn choose(
      accessor: &Accessor<T, Self>,
      title: Option<String>,
      message: Option<String>,
      options: Vec<ui::Choice>,
   ) -> Option<u32> {
      // A blocking hook holds up the thread that would draw the chooser, and
      // can't outlast its deadline waiting on the user anyway.
      let (blocking, options) = accessor.with(|mut access| {
         let guest = access.get();
         (guest.blocking, guest.choices(options))
      });
      if blocking {
         return None;
      }
      let options = options.ok()?;
      let platform = crate::platform()?;
      let (tx, rx) = oneshot::channel();
      // The platform waits on the user, so it waits on its own thread.
      std::thread::Builder::new()
         .name("sunbird-wasm-choose".to_owned())
         .spawn(move || {
            let picked = platform
               .choose(title.as_deref(), message.as_deref(), &options)
               .inspect_err(|refused| log::warn!("choose: {:?}", refusal(*refused)))
               .ok()
               .flatten();
            let _ = tx.send(picked);
         })
         .ok()?;
      rx.await.ok().flatten()
   }
}

/// The session and `tag` of action `id`.
fn registered(id: u64) -> Option<(Arc<Session>, u32)> {
   lock(&REGISTRATIONS)
      .iter()
      .find(|registration| registration.id == id)
      .and_then(|registration| Some((registration.session.upgrade()?, registration.tag)))
}

#[derive(Clone)]
struct Tap {
   id:       u64,
   session:  Weak<Session>,
   tag:      u32,
   modifier: Option<ui::TapModifier>,
}

static TAPS: Mutex<Vec<Tap>> = Mutex::new(Vec::new());

/// Holds the list while it turns the platform's double taps on, so a last
/// removal racing a first addition can't leave them off.
pub(crate) fn add_tap(
   id: u64,
   session: Weak<Session>,
   tag: u32,
   modifier: Option<ui::TapModifier>,
) -> Result<(), ui::UiError> {
   let platform = crate::platform().ok_or(ui::UiError::NotOnThisPlatform)?;
   let mut taps = lock(&TAPS);
   if taps.is_empty() {
      platform.double_taps(true).map_err(refusal)?;
   }
   taps.push(Tap {
      id,
      session,
      tag,
      modifier,
   });
   drop(taps);
   Ok(())
}

pub(crate) fn remove_tap(id: u64) {
   let mut taps = lock(&TAPS);
   taps.retain(|tap| tap.id != id);
   if taps.is_empty()
      && let Some(platform) = crate::platform()
   {
      let _ = platform.double_taps(false);
   }
}

#[must_use]
pub fn double_tapped(message: &str, modifiers: Option<TapModifiers>) -> Option<Gesture> {
   let taps = lock(&TAPS).clone();
   let lease = lease_of(message);
   let gesture = taps.into_iter().find_map(|tap| {
      if !accepts_modifier(tap.modifier, modifiers) {
         return None;
      }
      let session = tap.session.upgrade()?;
      let root = lease.root();
      session
         .blocking(async |accessor, exports| {
            let Some(handler) = exports.ui.as_ref() else {
               return Ok(None);
            };
            let message = accessor.with(|mut access| access.get().table.push(root))?;
            let borrowed = Resource::new_borrow(message.rep());
            let gesture = handler
               .call_double_tapped(accessor, tap.tag, borrowed)
               .await;
            accessor.with(|mut access| access.get().table.delete(message))?;
            gesture
         })
         .flatten()
   });
   lease.end();
   gesture.map(|gesture| {
      match gesture {
         ui::Gesture::Reply => Gesture::Reply,
         ui::Gesture::Edit => Gesture::Edit,
      }
   })
}

const fn accepts_modifier(required: Option<ui::TapModifier>, held: Option<TapModifiers>) -> bool {
   match (required, held) {
      (Some(ui::TapModifier::Ctrl), Some(held)) => held.ctrl,
      (Some(ui::TapModifier::Shift), Some(held)) => held.shift,
      _ => true,
   }
}

#[derive(Clone)]
struct VoiceJoin {
   id:      u64,
   session: Weak<Session>,
   tag:     u32,
}

static VOICE_JOINS: Mutex<Vec<VoiceJoin>> = Mutex::new(Vec::new());

/// Holds the list while it turns the platform's voice join hook on, so a last
/// removal racing a first addition can't leave it off.
pub(crate) fn add_voice_join(
   id: u64,
   session: Weak<Session>,
   tag: u32,
) -> Result<(), ui::UiError> {
   let platform = crate::platform().ok_or(ui::UiError::NotOnThisPlatform)?;
   let mut hooks = lock(&VOICE_JOINS);
   if hooks.is_empty() {
      platform.voice_joins(true).map_err(refusal)?;
   }
   hooks.push(VoiceJoin { id, session, tag });
   drop(hooks);
   Ok(())
}

pub(crate) fn remove_voice_join(id: u64) {
   let mut hooks = lock(&VOICE_JOINS);
   hooks.retain(|hook| hook.id != id);
   if hooks.is_empty()
      && let Some(platform) = crate::platform()
   {
      let _ = platform.voice_joins(false);
   }
}

#[must_use]
pub fn voice_join(channel: u64) -> bool {
   let hooks = lock(&VOICE_JOINS).clone();
   for hook in hooks {
      let Some(session) = hook.session.upgrade() else {
         continue;
      };
      let allowed = session
         .blocking(async |accessor, exports| {
            let Some(handler) = exports.voice.as_ref() else {
               return Ok(true);
            };
            let verdict = handler
               .call_on_voice_join_request(accessor, hook.tag, channel)
               .await?;
            Ok(verdict == VoiceVerdict::Keep)
         })
         .unwrap_or(true);
      if !allowed {
         return false;
      }
   }
   true
}

fn lease_of(message: &str) -> Lease {
   let parsed = serde_json::from_str::<Json>(message).unwrap_or(Json::Null);
   Lease::new(&Doc::shared(parsed), false)
}

/// Whether action `id` shows on `message`, and `None` when the plugin could
/// not be asked, which a caller redrawing the row wants to tell from a no.
#[must_use]
pub fn asked(id: u64, message: &str) -> Option<bool> {
   let (session, tag) = registered(id)?;
   let lease = lease_of(message);
   let root = lease.root();
   let shown = session.blocking(async |accessor, exports| {
      let Some(handler) = exports.ui.as_ref() else {
         return Ok(false);
      };
      let message = accessor.with(|mut access| access.get().table.push(root))?;
      let borrowed = Resource::new_borrow(message.rep());
      let shown = handler.call_action_visible(accessor, tag, borrowed).await;
      accessor.with(|mut access| access.get().table.delete(message))?;
      shown
   });
   lease.end();
   shown
}

const fn from_wit(target: ui::MenuTarget) -> MenuTarget {
   match target {
      ui::MenuTarget::User => MenuTarget::User,
      ui::MenuTarget::Channel => MenuTarget::Channel,
      ui::MenuTarget::Guild => MenuTarget::Guild,
   }
}

/// `target` as the guest spells it.
const fn to_wit(target: MenuTarget) -> Option<ui::MenuTarget> {
   match target {
      MenuTarget::User => Some(ui::MenuTarget::User),
      MenuTarget::Channel => Some(ui::MenuTarget::Channel),
      MenuTarget::Guild => Some(ui::MenuTarget::Guild),
      MenuTarget::Message => None,
   }
}

/// The same for a menu row, `None` when the plugin could not be asked.
#[must_use]
pub fn menu_asked(id: u64, target: MenuTarget, on: u64) -> Option<bool> {
   let (session, tag) = registered(id)?;
   let target = to_wit(target)?;
   session.blocking(async |accessor, exports| {
      let Some(handler) = exports.menu.as_ref() else {
         return Ok(false);
      };
      handler.call_menu_action_visible(accessor, tag, target, on).await
   })
}

/// The rows of menu row `id`'s submenu for the thing the menu is on, as the
/// plugin labels them now, and `None` when it could not be asked.
#[must_use]
pub fn menu_children(id: u64, target: MenuTarget, on: u64) -> Option<Vec<ChoiceSpec>> {
   let (session, tag) = registered(id)?;
   let target = to_wit(target)?;
   let rows = session.blocking(async |accessor, exports| {
      let Some(handler) = exports.menu.as_ref() else {
         return Ok(Vec::new());
      };
      handler.call_menu_children(accessor, tag, target, on).await
   })?;
   Some(
      rows
         .into_iter()
         .map(|row| {
            ChoiceSpec {
               label:  row.label,
               icon:   row.icon.map(IconSpec::from),
               danger: row.danger,
            }
         })
         .collect(),
   )
}

pub fn menu_press(id: u64, child: Option<u32>, target: MenuTarget, on: u64) {
   let (Some((session, tag)), Some(target)) = (registered(id), to_wit(target)) else {
      return;
   };
   session.run(Box::new(move |accessor, instance| {
      Box::pin(async move {
         let Some(handler) = instance.menu.as_ref() else {
            return Ok(());
         };
         handler
            .call_on_menu_action(accessor, tag, child, target, on)
            .await
      })
   }));
}

pub fn press(id: u64, child: Option<u32>, message: &str) {
   let Some((session, tag)) = registered(id) else {
      return;
   };
   let lease = lease_of(message);
   session.run(Box::new(move |accessor, instance| {
      Box::pin(async move {
         let Some(handler) = instance.ui.as_ref() else {
            return Ok(());
         };
         let root = lease.root();
         let message = accessor.with(|mut access| access.get().table.push(root))?;
         let borrowed = Resource::new_borrow(message.rep());
         let pressed = handler
            .call_on_message_action(accessor, tag, child, borrowed)
            .await;
         accessor.with(|mut access| access.get().table.delete(message))?;
         lease.end();
         pressed
      })
   }));
}

pub fn gif_press(id: u64, gif: PickedGif) {
   let Some((session, tag)) = lock(&GIF_REGISTRATIONS)
      .iter()
      .find(|registration| registration.id == id)
      .and_then(|registration| Some((registration.session.upgrade()?, registration.tag)))
   else {
      return;
   };
   let gif = ui::PickedGif {
      url:    gif.url,
      src:    gif.src,
      width:  gif.width,
      height: gif.height,
   };
   session.run(Box::new(move |accessor, instance| {
      Box::pin(async move {
         match instance.gif.as_ref() {
            Some(handler) => handler.call_on_gif_action(accessor, tag, gif).await,
            None => Ok(()),
         }
      })
   }));
}
