//! phoenix on Phoenix's mobile clients: the UI-op bridge, the settings pages
//! and the UI patches. Android adds JNI for HTTP, SQL and the installer, iOS
//! uses Foundation and a bundled SQLite.

#![cfg(any(target_os = "android", target_os = "ios"))]

mod bridge;
mod debug;
mod discord;
#[cfg(target_os = "android")] mod discord_update;
#[cfg(all(any(target_os = "android", target_os = "ios"), target_arch = "aarch64"))]
mod favorite_media;
#[cfg(target_os = "android")] mod fetch;
#[cfg(target_os = "android")] mod fonts;
#[cfg(target_os = "android")] mod gate;
#[cfg(target_os = "ios")] mod foundation;
mod host;
#[cfg(target_os = "android")] mod install;
mod js;
#[cfg(target_os = "android")] mod jvm;
#[cfg(target_os = "android")] mod loader;
#[cfg(any(target_os = "android", target_os = "ios"))] mod located;
mod patches;
mod picker;
mod settings;
mod socket;
#[cfg(target_os = "android")] mod staff;
#[cfg(target_os = "android")] mod store;
mod themes;

#[cfg(target_os = "ios")] pub use foundation::force_engine;

pub(crate) use phoenix_runtime::highlight;

use std::{
   ffi::c_void,
   path::{
      Path,
      PathBuf,
   },
};

use phoenix_hook::image::Image;
#[cfg(target_os = "android")]
use phoenix_runtime::update::{
   LoaderUpdates,
   Slot,
   Update,
};
use phoenix_runtime::{
   ButtonSpec,
   ChoiceSpec,
   Error,
   Here,
   Holding,
   Look,
   LookError,
   MountSlot,
   Notice,
   PageControl,
   PageSpec,
   Platform,
   Plugin,
   Started,
   ThemeInfo,
   Tweak,
   UiRefusal,
   WasmAction,
   WasmDecorator,
   WasmTab,
   discord::{
      Authorization,
      DiscordError,
   },
   fetch::{
      FetchError,
      Request,
      Response,
   },
   permissions::{
      Permission,
      Permissions,
   },
   remote,
   store::{
      Rows,
      StoreError,
   },
};
use rquickjs::{
   Ctx,
   Object,
};

use crate::patches::banners::{
   self,
   BannerAction,
};

struct Mobile;

/// Starts phoenix inside Phoenix's mobile client.
pub fn start(home: PathBuf, bundled: Vec<Plugin>) -> Result<Started, Error> {
   let image = phoenix_runtime::target()?;
   #[cfg(target_os = "android")]
   gate::open(&image, &home);
   let registry = phoenix_runtime::hook(&image)?;
   phoenix_runtime::start_hooked(&Mobile, image, registry, home, bundled)
}

/// Phoenix Unlock's green, for update banners.
pub(crate) const ACCENT: i64 = 0xFF23_A55A;

impl Platform for Mobile {
   fn send(&self, request: &Request) -> Result<Response, FetchError> {
      #[cfg(target_os = "android")]
      return fetch::send(request);
      #[cfg(target_os = "ios")]
      return foundation::send(request);
   }

   fn query(&self, database: &Path, sql: &str, args: &[String]) -> Result<Rows, StoreError> {
      #[cfg(target_os = "android")]
      return store::query(database, sql, args);
      #[cfg(target_os = "ios")]
      return phoenix_runtime::store::sqlite(database, sql, args);
   }

   fn discord(
      &self,
      method: &str,
      path: &str,
      headers: Vec<(String, String)>,
      body: Vec<u8>,
   ) -> Result<Response, DiscordError> {
      discord::send(method, path, headers, body)
   }

   fn authorize(&self, request: &Authorization) -> Result<String, DiscordError> {
      discord::authorize(request)
   }

   fn init(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
      ctx.store_userdata(js::Mobile::default())
         .map_err(|err| rquickjs::Exception::throw_internal(ctx, &err.to_string()))?;
      Ok(())
   }

   fn api<'js>(
      &self,
      ctx: &Ctx<'js>,
      plugin: &str,
      permissions: &Permissions,
      api: &Object<'js>,
      messages: &Object<'js>,
   ) -> rquickjs::Result<()> {
      js::messages::patch_api(ctx, plugin, permissions, api, messages)?;
      api.set("themes", js::themes::object(ctx, plugin)?)?;
      if permissions.allows(Permission::Hooks) {
         api.set("bridge", js::bridge::bridge_object(ctx)?)?;
      }
      Ok(())
   }

   fn unload(&self, ctx: &Ctx<'_>, plugin: &str) {
      js::unload(ctx, plugin);
      themes::looks::release(&themes::looks::Owner::Js(plugin.to_owned()));
   }

   #[cfg(target_os = "android")]
   fn staff(&self, image: &'static Image<'static>) {
      staff::start(image);
   }

   #[cfg(target_os = "ios")]
   fn staff(&self, _image: &'static Image<'static>) {}

   #[cfg(target_os = "android")]
   fn gateway(&self, store: *mut c_void) {
      bridge::jni::attach();
      // SAFETY: every registry handler takes the store state first, and this
      // runs inside one.
      unsafe { staff::apply(store) };
   }

   #[cfg(target_os = "ios")]
   fn gateway(&self, _store: *mut c_void) {}

   fn rewritten(&self, original: String, shown: String) {
      patches::remember_original(shown, original);
   }

   #[cfg(target_os = "android")]
   fn before_plugins(&self, home: &Path) {
      // Still inside the loader's constructor, before the guest renders.
      if let Some(state) = phoenix_runtime::state() {
         themes::start(&state.image, home);
      }
      phoenix_runtime::update::adopt_staged(home, &home.join("plugins"));
   }

   #[cfg(target_os = "ios")]
   fn before_plugins(&self, home: &Path) {
      if let Some(state) = phoenix_runtime::state() {
         themes::start(&state.image, home);
         bridge::ios::start(&state.image);
      }
   }

   fn started(&self, _first_run: bool, _plugins: &[String]) {
      // The shell is a saved setting here, so it comes back on at launch.
      phoenix_runtime::remote::ensure_started();
      #[cfg(target_os = "android")]
      if let Some(state) = phoenix_runtime::state() {
         loader::forget_update(&state.files_dir());
      }
      std::thread::spawn(|| {
         match host::load() {
            Ok(()) => themes::names_loaded(),
            Err(err) => log::error!("host names: {err}"),
         }
      });
      #[cfg(target_os = "android")]
      phoenix_runtime::initial_plugins::start_downloads();
      settings::start();
      patches::start();
      patches::commands::add_command(patches::commands::Command {
         name:        phoenix_runtime::debug::COMMAND.to_owned(),
         description: phoenix_runtime::debug::DESCRIPTION.to_owned(),
         icon:        None,
         plugin:      "Kittycord".to_owned(),
      });
      bridge::install(Box::new(socket::Socket));
   }

   fn refresh(&self) {
      settings::refresh();
   }

   fn logged(&self, target: &str) {
      // A warning from refreshing the page would refresh it again, forever.
      if !target.starts_with(concat!(module_path!(), "::settings")) {
         settings::log_changed();
      }
   }

   fn toast(&self, message: &str) {
      let _ = picker::toast(message);
   }

   fn banner(
      &self,
      _plugin: &str,
      title: &str,
      body: Option<&str>,
      sticky: bool,
      _picture: Option<phoenix_runtime::BannerPicture<'_>>,
   ) {
      patches::banners::show_banner(
         title.to_owned(),
         body.map(str::to_owned),
         None,
         None,
         if sticky { 0 } else { 5000 },
         patches::banners::BannerAction::None,
      );
   }

   fn here(&self) -> Here {
      patches::here()
   }

   /// Phoenix's settings rows stand in for a radio group and a checkbox, and
   /// it has nothing like the others.
   fn page_control(&self, control: PageControl) -> Result<(), UiRefusal> {
      match control {
         PageControl::Radio | PageControl::Checkbox => Ok(()),
         PageControl::Segmented
         | PageControl::Progress
         | PageControl::Slider
         | PageControl::Badge => {
            Err(UiRefusal::NotOnThisPlatform)
         },
      }
   }

   fn insert_composer(&self, text: &str) -> Result<(), UiRefusal> {
      patches::commands::queue_insert_composer(text)
   }

   fn command_added(
      &self,
      command: &phoenix_runtime::WasmCommand,
   ) -> Result<(), phoenix_runtime::CommandRefusal> {
      patches::commands::add_wasm_command(command)
   }

   fn command_removed(&self, id: u64) {
      patches::commands::remove_wasm_command(id);
   }

   fn take(&self, plugin: &str, tweak: Tweak) -> Result<Holding, UiRefusal> {
      match tweak {
         Tweak::NoHaptics => Ok(Holding::Tweak(bridge::disable_haptics(plugin.to_owned()))),
         Tweak::OpenUnloadedUsers => Ok(Holding::Tweak(patches::mentions::take())),
         #[cfg(all(any(target_os = "android", target_os = "ios"), target_arch = "aarch64"))]
         Tweak::FavoriteMedia => favorite_media::take().map(Holding::Tweak),
         #[cfg(not(all(any(target_os = "android", target_os = "ios"), target_arch = "aarch64")))]
         Tweak::FavoriteMedia => Err(UiRefusal::NotOnThisPlatform),
         Tweak::HideFriendRequestCount
         | Tweak::HideMessageRequestCount
         | Tweak::KeepDmCalls
         | Tweak::NoAfkMove
         | Tweak::SaveAvatars
         | Tweak::CollapseChannels
         | Tweak::ExpandProfileRoles
         | Tweak::StayAfterForward
         | Tweak::NoF1
         | Tweak::SuperReactions
         | Tweak::NativeTitlebar
         | Tweak::QuickReactions(_)
         | Tweak::SoundVolume(_)
         | Tweak::SpotifyKeepPlayingInVoice
         | Tweak::SpotifyKeepActivityWhenIdle
         | Tweak::UnlockStreamQuality
         | Tweak::WheelLineHeight
         | Tweak::NoAnimationMessageFade
         | Tweak::CtrlEnterSend
         | Tweak::GifPaste => Err(UiRefusal::NotOnThisPlatform),
      }
   }

   fn hide(&self, plugin: &str, id: &str) -> Result<Holding, UiRefusal> {
      Ok(Holding::Hidden(patches::hidden::hide(plugin.to_owned(), id.to_owned())))
   }

   fn let_go(&self, holding: Holding) {
      match holding {
         #[cfg(all(any(target_os = "android", target_os = "ios"), target_arch = "aarch64"))]
         Holding::Tweak(id) if favorite_media::release(id) => {},
         Holding::Tweak(id) if patches::mentions::release(id) => {},
         Holding::Tweak(id) => bridge::enable_haptics(id),
         Holding::Hidden(id) => patches::hidden::unhide(id),
      }
   }

   fn pickers(&self, picker: phoenix_runtime::Picker, on: bool) {
      patches::set_wasm_picker(picker, on);
   }

   fn double_taps(&self, on: bool) -> Result<(), UiRefusal> {
      patches::double_tap::set(on);
      Ok(())
   }

   fn themes(&self) -> Result<Vec<ThemeInfo>, LookError> {
      if !themes::supported() {
         return Err(LookError::NotOnThisPlatform);
      }
      Ok(themes::looks::list()
         .into_iter()
         .map(|theme| {
            ThemeInfo {
               file:        theme.file,
               name:        theme.name,
               description: theme.description,
               author:      theme.author,
            }
         })
         .collect())
   }

   fn set_look(&self, id: u64, look: &Look) -> Result<(), LookError> {
      let owner = themes::looks::Owner::Wasm(id);
      match look {
         Look::ThemeFile(file) => themes::looks::apply_file(owner, file).map_err(LookError::Failed),
         Look::ThemeCss(css) => {
            if !themes::supported() {
               return Err(LookError::NotOnThisPlatform);
            }
            themes::looks::set_css(owner, css)
               .then_some(())
               .ok_or_else(|| LookError::Failed("the CSS sets no supported tokens".to_owned()))
         },
         Look::Fonts { .. } => Err(LookError::NotOnThisPlatform),
      }
   }

   fn drop_look(&self, id: u64) {
      themes::looks::release(&themes::looks::Owner::Wasm(id));
   }

   #[cfg(target_os = "android")]
   fn import_font(&self, plugin: &str) -> Result<bool, phoenix_runtime::LookError> {
      fonts::import(plugin).map_err(phoenix_runtime::LookError::Failed)
   }

   #[cfg(target_os = "android")]
   fn set_face(
      &self,
      plugin: &str,
      face: phoenix_runtime::Face,
   ) -> Result<(), phoenix_runtime::LookError> {
      let face = match face {
         phoenix_runtime::Face::Discord => return Ok(()),
         phoenix_runtime::Face::System => fonts::Face::System,
         phoenix_runtime::Face::Imported => fonts::Face::Imported,
      };
      fonts::apply(plugin, face).map_err(phoenix_runtime::LookError::Failed)
   }

   fn restart(&self) -> Result<(), phoenix_runtime::LookError> {
      themes::restart().map_err(phoenix_runtime::LookError::Failed)
   }

   fn copy(&self, text: &str) -> Result<(), UiRefusal> {
      picker::copy(text).map_err(|err| {
         log::warn!("copy: {err}");
         UiRefusal::Failed
      })
   }

   fn open_url(&self, url: &str) -> Result<(), UiRefusal> {
      picker::open(url).map_err(|err| {
         log::warn!("open {url}: {err}");
         UiRefusal::Failed
      })
   }

   fn notify(&self, notice: Notice<'_>) {
      match notice {
         Notice::UpdateAvailable(update) => {
            // The IPA is signed, so iOS takes a new loader only from a
            // reinstall, and applying one in-app can only say so.
            let action = if cfg!(target_os = "ios") && update.loader.is_some() {
               BannerAction::OpenSite
            } else {
               BannerAction::ApplyUpdate
            };
            let body = update.loader.as_ref().map_or_else(
               || {
                  format!(
                     "Updated plugins: {}, tap to update now",
                     update.plugins.join(", ")
                  )
               },
               |version| {
                  if self.loader_updates().in_app() {
                     format!("Build {version}, tap to update in-app")
                  } else if cfg!(target_os = "ios") {
                     format!("Build {version}, patch a new IPA on the site")
                  } else {
                     format!("Build {version}, {}", self.loader_update_hint())
                  }
               },
            );
            banners::show_banner(
               "Kittycord update available".to_owned(),
               Some(body),
               Some("res://ic_mana_puzzle_piece_retry".to_owned()),
               Some(ACCENT),
               8000,
               action,
            );
         },
         Notice::PluginsUpdated(names) => {
            banners::show_banner(
               "Plugins updated".to_owned(),
               Some(format!("Reloaded: {}", names.join(", "))),
               Some("res://ic_mana_checkmark_large".to_owned()),
               Some(ACCENT),
               4500,
               BannerAction::None,
            );
         },
      }
   }

   #[cfg(target_os = "android")]
   fn loader_updates(&self) -> LoaderUpdates {
      if loader::sunbird_signed() {
         LoaderUpdates::InApp
      } else {
         LoaderUpdates::ByHand
      }
   }

   #[cfg(target_os = "android")]
   fn loader_update_hint(&self) -> &'static str {
      loader::REPATCH
   }

   #[cfg(target_os = "ios")]
   fn loader_update_hint(&self) -> &'static str {
      "patch a new IPA on kittycord.dev and install it over this one"
   }

   #[cfg(target_os = "android")]
   fn update_loader(&self, slot: Slot, version: &str, update: &Update) {
      loader::install(slot, version, update);
   }

   fn route(&self, request: &remote::Request) -> Option<remote::Reply> {
      debug::route(request)
   }

   fn routes(&self) -> &'static str {
      debug::ROUTES
   }

   fn about(&self) -> Vec<(&'static str, String)> {
      #[cfg(target_os = "android")]
      {
         let property = |name| discord_update::property(name).unwrap_or_default();
         vec![
            (
               "System",
               format!(
                  "Android {} (SDK {}, {})",
                  property(c"ro.build.version.release"),
                  property(c"ro.build.version.sdk"),
                  property(c"ro.product.cpu.abi"),
               ),
            ),
            (
               "Device",
               format!(
                  "{} {}",
                  property(c"ro.product.manufacturer"),
                  property(c"ro.product.model")
               ),
            ),
            (
               "Discord",
               discord_update::running().unwrap_or_else(|| "unknown".to_owned()),
            ),
            (
               "Signed",
               if loader::sunbird_signed() { "Kittycord" } else { "another key" }.to_owned(),
            ),
         ]
      }
      #[cfg(not(target_os = "android"))]
      vec![("System", format!("iOS ({})", std::env::consts::ARCH))]
   }

   fn mount_button(
      &self,
      plugin: &str,
      slot: MountSlot,
      id: u64,
      button: &ButtonSpec,
   ) -> Result<(), UiRefusal> {
      patches::wasm::mount_button(plugin, slot, id, button)
   }

   fn update_button(&self, id: u64, button: &ButtonSpec) {
      patches::wasm::update_mounted(id, button);
   }

   fn unmount(&self, id: u64) {
      patches::wasm::unmount(id);
   }

   fn open_page(&self, id: u64, page: &PageSpec) -> Result<(), UiRefusal> {
      patches::tree::open(id, page);
      Ok(())
   }

   fn update_page(&self, id: u64, page: &PageSpec) {
      patches::tree::update(id, page);
   }

   fn close_page(&self, id: u64) {
      patches::tree::close(id);
   }

   fn choose(
      &self,
      title: Option<&str>,
      message: Option<&str>,
      options: &[ChoiceSpec],
   ) -> Result<Option<u32>, UiRefusal> {
      patches::wasm::choose(title, message, options)
   }

   fn action_added(&self, action: &WasmAction) -> Result<(), UiRefusal> {
      patches::wasm::action_added(action)
   }

   fn action_removed(&self, action: &WasmAction) {
      patches::wasm::action_removed(action);
   }

   fn decorator_added(&self, decorator: &WasmDecorator) {
      patches::wasm::decorator_added(decorator);
   }

   fn decorator_removed(&self, decorator: &WasmDecorator) {
      patches::wasm::decorator_removed(decorator);
   }

   fn tab_added(&self, tab: &WasmTab) -> Result<(), UiRefusal> {
      patches::wasm::tab_added(tab);
      Ok(())
   }

   fn tab_removed(&self, tab: &WasmTab) {
      patches::wasm::tab_removed(tab);
   }

   fn show_tab(
      &self,
      tab: &WasmTab,
      user: u64,
      id: u64,
      page: &PageSpec,
   ) -> Result<(), UiRefusal> {
      let contribution =
         patches::wasm::tab_contribution(tab.id).ok_or(UiRefusal::NotOnThisPlatform)?;
      patches::tree::show_tab(contribution, user, id, page);
      Ok(())
   }

   fn redecorate(&self, decorator: &WasmDecorator, id: Option<u64>) {
      patches::wasm::redecorate(decorator, id);
   }
}
