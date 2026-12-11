//! The desktop share of the `phoenix` object: `phoenix.ui` and message
//! accessories, and `phoenix.native` for the console.

pub mod commands;
pub mod fonts;
pub mod native;
pub mod themes;
pub mod ui;

use std::{
   cell::RefCell,
   collections::HashMap,
};

use phoenix_runtime::ShortcutSpec as Shortcut;
use rquickjs::{
   Ctx,
   Function,
   JsLifetime,
};

use crate::{
   accessories,
   context_menu,
   double_click,
   emoji,
   holds,
   js::{
      commands::Registered,
      ui::{
         DesktopAccessory,
         DesktopAction,
         DesktopMember,
      },
   },
   looks::{
      self,
      Owner,
   },
   members::Place,
   server_tooltip,
   shortcuts,
   sticker,
   toolbar,
};

/// What plugins registered with the desktop UI, kept in the runtime's userdata
/// next to the core's registry.
#[derive(Default)]
pub struct Desktop<'js> {
   /// `phoenix.ui.addMessageAccessory` callbacks.
   pub accessories:      RefCell<Vec<DesktopAccessory<'js>>>,
   /// `phoenix.ui.addMemberDecoration` callbacks.
   pub members:          RefCell<Vec<DesktopMember<'js>>>,
   /// `phoenix.ui.addMessageHeaderDecoration` callbacks.
   pub headers:          RefCell<Vec<DesktopMember<'js>>>,
   /// `phoenix.ui.addServerTooltip` callbacks.
   pub server_tooltips:  RefCell<Vec<DesktopMember<'js>>>,
   /// `phoenix.ui.addChannelDecoration` callbacks.
   pub channels:         RefCell<Vec<DesktopMember<'js>>>,
   /// `phoenix.ui.addMessageAction` callbacks.
   pub actions:          RefCell<Vec<DesktopAction<'js>>>,
   /// Active `phoenix.ui.openPage` button callbacks, keyed by button ID.
   pub page_buttons:     RefCell<HashMap<u64, (u64, String, Function<'js>)>>,
   /// `phoenix.ui.notify` `onPress` callbacks, keyed by banner ID.
   pub notices:          RefCell<HashMap<u64, (String, Function<'js>)>>,
   /// `phoenix.messages.onEmojiPick` handlers by id and plugin. Desktop has
   /// no picker presses to give them, only the unlock they turn on.
   pub emoji_pickers:    RefCell<Vec<(u64, String)>>,
   /// `phoenix.messages.onStickerPick` handlers by id and plugin.
   pub sticker_pickers:  RefCell<Vec<(u64, String, Function<'js>)>>,
   /// `phoenix.ui.onEvent("rowDoubleTap")` handlers by id and plugin.
   pub double_taps:      RefCell<Vec<(u64, String, Function<'js>)>>,
   /// `phoenix.ui.addHeaderButton` handlers by id and plugin.
   pub header_buttons:   RefCell<Vec<(u64, String, Function<'js>)>>,
   /// `phoenix.ui.addComposerButton` presses by id and plugin.
   pub composer_buttons: RefCell<Vec<(u64, String, Function<'js>)>>,
   /// `phoenix.ui.addServerListButton` presses by id and plugin.
   pub rail_buttons:     RefCell<Vec<(u64, String, Function<'js>)>>,
   /// `phoenix.ui.addShortcut` handlers by id and plugin.
   pub shortcuts:        RefCell<Vec<(u64, String, Shortcut, Function<'js>)>>,
   /// `phoenix.ui.addUserPanel` panels by id and plugin.
   pub user_panels:      RefCell<Vec<(u64, String)>>,
   /// The presses of those panels' buttons.
   pub user_panel_buttons: RefCell<Vec<ui::UserPanelPress<'js>>>,
   /// `phoenix.commands.register` commands by lowercase name.
   pub commands:         RefCell<HashMap<String, Registered<'js>>>,
}

impl<'js> Desktop<'js> {
   /// The decorations `place` draws.
   pub const fn decorations(&self, place: Place) -> &RefCell<Vec<DesktopMember<'js>>> {
      match place {
         Place::Members => &self.members,
         Place::Headers => &self.headers,
         Place::Channels => &self.channels,
      }
   }
}

// SAFETY: every field is bound to 'js, and Changed swaps exactly that lifetime.
unsafe impl<'js> JsLifetime<'js> for Desktop<'js> {
   type Changed<'to> = Desktop<'to>;
}

/// Drops the server tooltip lines `name` added, and repaints the tooltip on
/// screen without them.
fn unload_server_tooltips(registry: &Desktop<'_>, name: &str) {
   let mut tooltips = registry.server_tooltips.borrow_mut();
   let before = tooltips.len();
   tooltips.retain(|entry| entry.plugin != name);
   if tooltips.len() != before {
      server_tooltip::set_active_count(tooltips.len());
      server_tooltip::clear_cache();
   }
}

/// Drops the accessories, member decorations, server tooltip lines, context
/// menu actions, open page callbacks, banners, emoji pick handlers, hidden
/// counts, call idle holds, avatar viewer unlocks, sidebar collapses, forward
/// stays, header, composer and server list buttons and shortcuts `name`
/// registered and redraws Discord without them.
pub fn unload(ctx: &Ctx<'_>, name: &str) {
   let Some(registry) = ctx.userdata::<Desktop<'_>>() else {
      return;
   };
   let mut list = registry.accessories.borrow_mut();
   let before = list.len();
   list.retain(|entry| entry.plugin != name);
   if list.len() != before {
      accessories::set_active_count(list.len());
      accessories::clear_cache();
      accessories::redraw();
   }
   drop(list);

   unload_server_tooltips(&registry, name);

   for place in [Place::Members, Place::Headers, Place::Channels] {
      let mut decorations = registry.decorations(place).borrow_mut();
      let before = decorations.len();
      decorations.retain(|entry| entry.plugin != name);
      if decorations.len() != before {
         place.decorations().set_active_count(decorations.len());
         place.decorations().clear_cache();
         place.redraw();
      }
   }

   let mut actions = registry.actions.borrow_mut();
   let before_actions = actions.len();
   actions.retain(|entry| entry.plugin != name);
   if actions.len() != before_actions {
      let meta = actions.iter().map(DesktopAction::meta).collect();
      context_menu::sync_actions(meta);
   }
   drop(actions);

   registry
      .page_buttons
      .borrow_mut()
      .retain(|_, (_, plugin, _)| plugin != name);
   registry
      .notices
      .borrow_mut()
      .retain(|_, (plugin, _)| plugin != name);
   crate::notices::remove_plugin(name);

   let mut pickers = registry.emoji_pickers.borrow_mut();
   pickers.retain(|(_, plugin)| plugin != name);
   emoji::unlock(!pickers.is_empty());
   drop(pickers);

   registry.sticker_pickers.borrow_mut().retain(|(_, plugin, _)| plugin != name);
   sticker::set_active(!registry.sticker_pickers.borrow().is_empty());

   let mut taps = registry.double_taps.borrow_mut();
   taps.retain(|(_, plugin, _)| plugin != name);
   double_click::set_active(!taps.is_empty());
   drop(taps);

   registry
      .header_buttons
      .borrow_mut()
      .retain(|(id, plugin, _)| {
         let held = plugin == name;
         if held {
            toolbar::remove(*id);
         }
         !held
      });

   ui::unload_composer_buttons(&registry, name);
   ui::unload_rail_buttons(&registry, name);

   registry
      .shortcuts
      .borrow_mut()
      .retain(|(_, plugin, shortcut, _)| {
         let held = plugin == name;
         if held {
            shortcuts::release(shortcut);
         }
         !held
      });

   ui::unload_user_panels(&registry, name);
   crate::views::remove(None, name);

   holds::forget(name);
   commands::unload(&registry, name);
   looks::release(&Owner::Js(name.to_owned()));
}
