//! phoenix on Desktop Phoenix: the access gate, the HTTP transport hooks, the
//! Sunbird pages in User Settings, message accessories, member list
//! decorations and the tray.

#![cfg(any(windows, target_os = "macos", target_os = "linux"))]

mod accessories;
mod avatar_viewer;
mod backdrop;
mod badges;
mod builtins;
mod cache;
mod call_buttons;
mod call_idle;
mod channel_gate;
mod channels;
mod clients;
mod commands;
mod completions;
mod composer;
mod config;
mod context_menu;
mod counts;
#[cfg(any(x86_desktop, target_os = "macos"))]
mod ctrl_enter;
mod discord;
mod discord_pins;
#[cfg(any(windows, target_os = "linux"))] mod discord_prompt;
#[cfg(any(windows, target_os = "linux"))] mod discord_update;
mod discord_version;
#[cfg(x86_desktop)]
mod dm_tag;
#[cfg(any(windows, target_os = "linux"))]
#[path = "../../inject/src/distro.rs"]
mod distro;
mod edge_scroll;
mod elements;
mod double_click;
mod emoji;
#[cfg(x86_desktop)]
mod favorite_media;
mod fetch;
mod folder_icons;
mod forward;
mod frames;
mod gateway_send;
mod gif_menu;
#[cfg(any(x86_desktop, arm64_desktop))]
mod gif_paste;
mod gif_picker;
mod gpui;
#[cfg(any(x86_desktop, target_os = "macos"))]
mod gpui_shortcuts;
mod gpui_font;
mod gpui_theme;
mod headers;
mod health;
mod holds;
mod icons;
mod js;
#[cfg(target_os = "macos")]
mod krisp;
mod located;
mod looks;
pub mod mana_theme;
mod managed;
mod markup;
mod members;
mod message;
#[cfg(x86_desktop)]
mod message_fade;
mod modal;
mod notices;
mod observers;
mod onboarding;
mod os;
mod pending_delete;
mod reactions;
#[cfg(any(x86_desktop, target_os = "macos"))]
mod read_state;
mod ready;
mod recovery;
#[cfg(any(x86_desktop, target_os = "macos"))]
mod redraw;
#[cfg(windows)]
mod restart;
mod roles;
mod rows;
mod safe_mode;
mod selectable;
mod server_list;
mod server_tooltip;
mod settings;
mod shortcuts;
mod sidebar;
mod sound_volume;
mod spotify;
mod staff;
mod sticker;
mod stream;
mod super_reactions;
#[cfg(target_os = "linux")]
mod titlebar;
mod toolbar;
mod unread_badge;
mod user_link;
mod user_panel;
#[cfg(windows)]
#[path = "../../inject/src/channel.rs"]
mod channel;
#[cfg(windows)]
#[path = "../../inject/src/version_info.rs"]
mod version_info;
mod views;
#[cfg(any(x86_desktop, arm64_desktop))]
mod voice_join;
#[cfg(all(target_os = "linux", x86_desktop))] mod wheel;

use std::{
   collections::HashMap,
   ffi::c_void,
   path::{
      Path,
      PathBuf,
   },
   sync::{
      Arc,
      LazyLock,
      Mutex,
      PoisonError,
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   ButtonSpec,
   ButtonStyle,
   ChoiceSpec,
   Decoration,
   DiscordBuild,
   Error,
   Here,
   Holding,
   IconSpec,
   Look,
   LookError,
   MountSlot,
   Notice,
   PageEvent,
   PageControl,
   PageKind,
   PageNode,
   PageSpec,
   PanelSpec,
   Picker,
   Platform,
   Plugin,
   ShortcutSpec,
   Started,
   ThemeInfo,
   Tweak,
   UiRefusal,
   WasmAction,
   WasmCompletions,
   WasmDecorator,
   WasmGifAction,
   WasmTab,
   account::FrontAccount,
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
   remote::{
      self,
      Done,
   },
   store::{
      self,
      Rows,
      StoreError,
   },
};
use phoenix_sigs::registry::GatewayRegistry;
use rquickjs::{
   Ctx,
   Object,
};

use crate::{
   call_idle::Timer,
   composer::buttons,
   counts::Count,
   holds::Hold,
};
use crate::os::{
   DesktopOs,
   Os,
};

struct Desktop;

/// The slot each mounted wasm button is drawn in, by its id.
static MOUNTED: LazyLock<Mutex<HashMap<u64, MountSlot>>> = LazyLock::new(Mutex::default);

/// The modal each open wasm page is drawn in, by the page's id.
static PAGES: LazyLock<Mutex<HashMap<u64, u64>>> = LazyLock::new(Mutex::default);

/// Wasm page `id` as a modal page holding its tree.
fn page_modal(id: u64, page: &PageSpec) -> modal::PageModalSpec {
   let mut root = page.root.clone();
   let mut sections = Vec::with_capacity(3);
   // A page's last child, when it is a primary button, is its main action:
   // drawn in the footer as Discord's dialogs do, and run by Enter. A dialog
   // has a footer of its own.
   let main = root.children.last().filter(|_| page.dialog.is_none()).and_then(|last| {
      match &last.kind {
         PageKind::Button {
            label,
            style: ButtonStyle::Primary,
            disabled: false,
            ..
         } => Some((last.key, label.clone())),
         _ => None,
      }
   });
   if let Some((key, label)) = main {
      root.children.pop();
      sections.push(modal::ModalSection::Footer(vec![modal::ModalButton {
         label,
         danger: false,
         primary: true,
         on_press: Arc::new(move || {
            phoenix_runtime::wasm_page_event(id, PageEvent::Pressed(key));
         }),
      }]));
   }
   if let Some(dialog) = &page.dialog {
      sections.push(modal::ModalSection::Dialog {
         subtitle: dialog.subtitle.clone(),
         size:     dialog.size,
      });
      let mut buttons = Vec::new();
      if let Some(footer) = &dialog.footer {
         footer_buttons(id, footer, &mut buttons);
      }
      sections.push(modal::ModalSection::Footer(buttons));
   }
   sections.insert(0, modal::ModalSection::Tree {
      page: id,
      root,
      on_event: Arc::new(move |event| phoenix_runtime::wasm_page_event(id, event)),
   });
   modal::PageModalSpec {
      title: page.title.clone(),
      sections,
   }
}

/// The buttons in a dialog's `footer` tree, in order. A disabled one draws as
/// a secondary button and does nothing, so Enter skips it.
fn footer_buttons(id: u64, node: &PageNode, buttons: &mut Vec<modal::ModalButton>) {
   if let PageKind::Button {
      label,
      style,
      active,
      disabled,
      ..
   } = &node.kind
   {
      let (key, disabled) = (node.key, *disabled);
      buttons.push(modal::ModalButton {
         label:    label.clone(),
         danger:   *style == ButtonStyle::Danger && !disabled,
         primary:  (*style == ButtonStyle::Primary || *active) && !disabled,
         on_press: Arc::new(move || {
            if !disabled {
               phoenix_runtime::wasm_page_event(id, PageEvent::Pressed(key));
            }
         }),
      });
   }
   for child in &node.children {
      footer_buttons(id, child, buttons);
   }
}

/// A `POST /ui/choose` or `POST /ui/sheet` body.
#[derive(serde::Deserialize)]
struct DialogRequest {
   title:     Option<String>,
   message:   Option<String>,
   text:      Option<String>,
   monospace: Option<bool>,
   highlight: Option<bool>,
   options:   Option<Vec<DialogItem>>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum DialogItem {
   Label(String),
   Item {
      label:  String,
      #[serde(default)]
      danger: bool,
   },
}

#[derive(serde::Serialize)]
struct DialogAnswer {
   index: i32,
}

/// `GET /health`: what each patch came to, and whether the first-launch
/// modal's watchdog saw Discord draw.
#[derive(serde::Serialize)]
struct HealthReply {
   patches:        Vec<health::Patch>,
   window_seen:    bool,
   modal_rendered: bool,
}

/// Whether Discord's code is x86-64, which every locator in
/// `phoenix_sigs::desktop` and `http` decodes. On arm64 they are never run, so
/// an x86 patch can never land in arm64 code, and what they locate stays off.
pub(crate) const X86_CODE: bool = cfg!(target_arch = "x86_64");

/// The hooked function `hooked` returned as `F`, or `None` after logging the
/// error after `what`.
///
/// # Safety
///
/// `hooked` runs the hooked code with `F`'s ABI.
unsafe fn typed<F: Copy>(hooked: Result<usize, phoenix_hook::Error>, what: &str) -> Option<F> {
   const { assert!(size_of::<F>() == size_of::<usize>()) };
   match hooked {
      // SAFETY: forwarded from the caller.
      Ok(orig) => Some(unsafe { std::mem::transmute_copy::<usize, F>(&orig) }),
      Err(err) => {
         log::warn!("{what}: {err}");
         None
      },
   }
}

/// Hooks `target` with `detour` and returns the trampoline as `F`, or logs the
/// error after `what`.
///
/// # Safety
///
/// Runs before Discord's threads reach `target`, `detour` has its ABI, and `F`
/// is its function pointer type.
pub(crate) unsafe fn hook<F: Copy>(
   image: &Image<'static>,
   target: usize,
   detour: usize,
   what: &str,
) -> Option<F> {
   // SAFETY: forwarded from the caller, and the trampoline runs `target`'s
   // displaced instructions.
   unsafe { typed(image.hook_entry(target, detour), what) }
}

/// Points the one call at `site` to `detour` and returns the call's original
/// target as `F`, or logs the error after `what`.
///
/// # Safety
///
/// Runs before Discord's threads reach `site`, `detour` takes the target's
/// arguments, and `F` is the target's function pointer type.
pub(crate) unsafe fn hook_call<F: Copy>(
   image: &Image<'static>,
   site: usize,
   detour: usize,
   what: &str,
) -> Option<F> {
   // SAFETY: forwarded from the caller.
   unsafe { typed(image.hook_call(site, &[], detour), what) }
}

/// Hooks an sret function `target` with `detour` (written in the x86-64
/// convention where the return slot is the first argument) and returns the
/// trampoline as `F`, wrapping both ends with arm64 sret thunks on macOS.
///
/// # Safety
///
/// Runs before Discord's threads reach `target`, `detour` has its x86-style
/// sret ABI, and `F` is its function pointer type.
pub(crate) unsafe fn hook_sret<F: Copy>(
   image: &Image<'static>,
   target: usize,
   detour: usize,
   what: &str,
) -> Option<F> {
   // SAFETY: forwarded from the caller.
   #[cfg(arm64_desktop)]
   let hooked = unsafe { image.hook_sret_entry(target, detour, None) };
   // SAFETY: forwarded from the caller.
   #[cfg(not(arm64_desktop))]
   let hooked = unsafe { image.hook_entry(target, detour) };
   // SAFETY: the trampoline runs `target`'s displaced instructions with `F`'s
   // ABI.
   unsafe { typed(hooked, what) }
}

/// `addr` callable the x86 way with its return slot first, through an
/// `sret_caller` thunk on arm64, where the slot goes in `x8`.
pub(crate) fn sret_wrap(addr: usize) -> Result<usize, &'static str> {
   if X86_CODE {
      Ok(addr)
   } else {
      phoenix_hook::image::sret_caller(addr).ok_or("no memory for sret caller thunk")
   }
}

/// The target and its swapped gateway registry, once [`prepare`] hooked them.
static PREPARED: Mutex<Option<(Image<'static>, &'static GatewayRegistry)>> = Mutex::new(None);

/// Hooks Discord from an APC queued by `DllMain` on Windows (outside the
/// loader lock, since indexing joins threads) or the constructor on Linux and
/// macOS, before its own code runs.
///
/// Desktop Phoenix settles on the access gate in its first frames and stops
/// reading the gateway registry and HTTP vtables once started, so hooks swapped
/// later from [`start`]'s thread never run. [`start`] picks up what this
/// hooked.
#[expect(clippy::too_many_lines, reason = "one line per feature, in install order")]
pub fn prepare(home: &Path) -> Result<(), Error> {
   use health::{
      critical,
      feature,
      require,
   };

   phoenix_runtime::set_platform(&Desktop);
   let image = phoenix_runtime::target()?;
   located::load(&image, home);
   let ix = located::LazyIndex::new(&image);
   located::prefetch(&ix);
   critical("access_gate", open_access_gate(&image, &ix));
   open_gate_extras(&image, &ix);
   match config::read(home) {
      Some(config) if config.patch_build_expiry => {
         feature("build_expiry", || remove_build_expiry(&image, &ix));
      },
      Some(_) => {},
      None => log::warn!(
         "launcher.conf exists but cannot be read, leaving build expiry as shipped"
      ),
   }
   settings::install(&image, &ix);
   critical(
      "gpui",
      require(gpui::located(), "GPUI builders did not decode"),
   );
   critical(
      "settings",
      require(
         settings::hooked(),
         "the User Settings section render is not hooked",
      ),
   );
   #[cfg(windows)]
   feature("restart", || restart::install(&image));
   feature("staff", || staff::prepare(&ix));
   #[cfg(x86_desktop)]
   feature("dm_tag", || dm_tag::install(&image, &ix));
   #[cfg(windows)]
   modal::install_redraw(&ix);
   #[cfg(any(x86_desktop, target_os = "macos"))]
   feature("targeted_redraw", || redraw::install(&image, &ix));
   modal::install(&image, &ix);
   #[cfg(any(x86_desktop, target_os = "macos"))]
   feature("gpui_shortcuts", || gpui_shortcuts::install(&image, &ix));
   #[cfg(any(x86_desktop, target_os = "macos"))]
   feature("ctrl_enter", || ctrl_enter::install(&image, &ix));
   feature("modal_dismiss", || modal::install_dismiss(&ix));
   if X86_CODE {
      selectable::install(&ix);
      edge_scroll::install(&ix);
   }
   let modal = require(modal::hooked(), "Workspace::render_overlays is not hooked");
   health::record("notices", health::Kind::Feature, modal.clone());
   critical("modal", modal);
   feature("context_menu", || context_menu::install(&image, &ix));
   feature("gif_menu", || gif_menu::install(&image, &ix));
   feature("completions", || completions::install(&image, &ix));
   feature("double_click", || double_click::pane::install(&ix));
   feature("clients", || clients::install(&image, &ix));
   #[cfg(any(x86_desktop, target_os = "macos"))]
   feature("mark_read", || read_state::install(&ix));
   if std::env::var_os("KITTYCORD_PLUGIN_COMMANDS").is_some() {
      feature("builtin_commands", || builtins::install(&image, &ix));
   }
   let header = X86_CODE.then(|| headers::locate(&image, &ix));
   feature("accessories", || accessories::install(&image, &ix));
   feature("profile_roles", || roles::install(&ix));
   feature("members", || members::install(&image, &ix));
   feature("channels", || channels::install(&image, &ix));
   if let Some(header) = header {
      feature("headers", || headers::install(&image, header));
   } else {
      #[cfg(arm64_desktop)]
      feature("headers", || headers::arm64::install(&image, &ix));
   }
   feature("unread_badge", || unread_badge::install(&image, &ix));
   feature("counts", || counts::install(&image, &ix));
   feature("server_tooltip", || server_tooltip::install(&image, &ix));
   feature("folder_icons", || folder_icons::install(&image, &ix));
   feature("server_list", || server_list::install(&image, &ix));
   feature("avatar_viewer", || avatar_viewer::install(&image, &ix));
   #[cfg(x86_desktop)]
   feature("favorite_media", || favorite_media::install(&image, &ix));
   feature("icons", || icons::install(&image, &ix));
   feature("composer", || composer::install(&ix));
   feature("composer_buttons", || composer::buttons::install(&image, &ix));
   feature("gif_picker", || gif_picker::install(&image, &ix));
   feature("user_panel", || user_panel::install(&image, &ix));
   if X86_CODE {
      views::install(&ix);
   }
   feature("spotify", || spotify::install(&ix));
   feature("sidebar", || sidebar::install(&image, &ix));
   feature("forward", || forward::install(&ix));
   feature("user_link", || user_link::install(&ix));
   feature("reactions", || reactions::install(&ix));
   feature("super_reactions", || super_reactions::install(&image, &ix));
   #[cfg(target_os = "linux")]
   feature("titlebar", || titlebar::install(&image, &ix));
   feature("toolbar", || toolbar::install(&image, &ix));
   feature("badges", || badges::install(&image, &ix));
   feature("emoji", || emoji::install(&image, &ix));
   feature("sticker", || sticker::install(&image, &ix));
   #[cfg(any(x86_desktop, arm64_desktop))]
   feature("gif_paste", || gif_paste::install(&image, &ix));
   #[cfg(any(x86_desktop, arm64_desktop))]
   feature("voice_join", || voice_join::install(&image, &ix));
   feature("stream", || stream::install(&image, &ix));
   #[cfg(all(target_os = "linux", x86_desktop))]
   feature("wheel", || wheel::install(&image, &ix));
   #[cfg(x86_desktop)]
   feature("message_fade", || message_fade::install(&image, &ix));
   feature("call_buttons", || call_buttons::install(&image, &ix));
   feature("call_idle_dm", || call_idle::install_dm(&image, &ix));
   feature("call_idle_afk", || call_idle::install_guild_afk(&image, &ix));
   feature("sound_volume", || sound_volume::install(&image, &ix));
   feature("gpui_font", || gpui_font::install(&image, &ix));
   feature("mana_theme", || mana_theme::install(&image, &ix));
   feature("gpui_theme", || gpui_theme::install(&image, &ix));
   feature("element_rules", || elements::install(&image, &ix));
   feature("window_frames", || frames::install(&ix));
   feature("os_redraw", || Os::install(&image, &ix));
   #[cfg(target_os = "macos")]
   feature("krisp", || krisp::install(&image));
   #[cfg(target_os = "linux")]
   feature("shortcuts", shortcuts::linux::install);
   let walked = located::get("registry::gateway", || {
      GatewayRegistry::locate(&image)
         .map(|walked| walked.entries().to_vec())
         .map_err(|err| err.to_string())
   });
   let registry = walked.map_or_else(
      // Walked again for the runtime's own error.
      |_| phoenix_runtime::hook(&image),
      |entries| phoenix_runtime::hook_walked(&image, GatewayRegistry::from_entries(entries)),
   );
   critical(
      "gateway",
      registry.as_ref().map(|_| ()).map_err(ToString::to_string),
   );
   if registry.is_ok() {
      // Before the direct-call hooks: READY is found from the handler's first
      // call, which reads as the hook's jump once the handler is hooked.
      feature("ready", || ready::install(&image, &ix));
      #[cfg(arm64_desktop)]
      feature("direct_calls", || route_direct_calls(&image));
      discord::install(&image, &ix);
      critical(
         "discord",
         require(discord::hooked(), "the HTTP transport is not hooked"),
      );
      feature("gateway_send", || gateway_send::install(&image, &ix));
      feature("dispatch_observers", || observers::install(&image, &ix));
      feature("optimistic_delete", || {
         accessories::install_optimistic_delete(&image, &ix);
      });
      feature("pending_delete", || pending_delete::install(&image, &ix));
   }
   feature("message", || message::install(&ix));
   health::log_summary();
   located::save();
   // The indexes are tens of MB and nothing reads them after startup.
   drop(ix);
   *PREPARED.lock().unwrap_or_else(PoisonError::into_inner) = Some((image, registry?));
   Ok(())
}

/// Opens the access gate for testing Discord without the plugin runtime.
pub fn open_gate_only(home: &Path) -> Result<(), Error> {
   phoenix_runtime::set_platform(&Desktop);
   let image = phoenix_runtime::target()?;
   let ix = located::LazyIndex::new(&image);
   let _ = open_access_gate(&image, &ix);
   open_gate_extras(&image, &ix);
   match config::read(home) {
      Some(config) if config.patch_build_expiry => {
         remove_build_expiry(&image, &ix);
      },
      Some(_) => {},
      None => log::warn!(
         "launcher.conf exists but cannot be read, leaving build expiry as shipped"
      ),
   }
   #[cfg(windows)]
   restart::install(&image);
   Ok(())
}

/// Starts phoenix inside Desktop Phoenix, on what [`prepare`] hooked.
pub fn start(home: PathBuf, bundled: Vec<Plugin>) -> Result<Started, Error> {
   safe_mode::begin(&home);
   mana_theme::load_persisted(&home);
   // `recovery` stages plugins for the loader it installs on every OS.
   phoenix_runtime::update::adopt_staged(&home, &home.join("plugins"));
   let prepared = PREPARED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .take();
   if let Some((image, registry)) = prepared {
      return phoenix_runtime::start_hooked(&Desktop, image, registry, home, bundled);
   }
   let started = (|| {
      let image = phoenix_runtime::target()?;
      let registry = phoenix_runtime::hook(&image)?;
      let ix = located::LazyIndex::new(&image);
      discord::install(&image, &ix);
      gateway_send::install(&image, &ix);
      observers::install(&image, &ix);
      phoenix_runtime::start_hooked(&Desktop, image, registry, home, bundled)
   })();
   // Without a runtime `started` never runs, so the offer to update is made
   // here.
   if started.is_err() && !health::snapshot().critical_failures().is_empty() {
      recovery::start();
   }
   started
}

/// Desktop Phoenix shows "This app isn't available for your account" from
/// `libdiscord_ops_surfaces::client_access::ClientAccessGate`, and blocks the
/// login on it. One function reads it (1 blocked, 2 no gate, also what a
/// missing value reads as), and the gate is only considered while it is not 2:
/// its small caller is `signed_in && access(..) != 2`. This makes it return 2.
/// Discord settles on the gate within its first frames, so the loader calls
/// this from `DllMain` or the constructor, before Discord's own code.
fn open_access_gate(
   image: &Image<'static>,
   ix: &crate::located::LazyIndex<'_>,
) -> Result<(), String> {
   /// `mov al, 2; ret`
   const ALLOWED: [u8; 3] = [0xB0, 0x02, 0xC3];

   let allowed = if X86_CODE {
      &ALLOWED[..]
   } else {
      &phoenix_sigs::locate::NO_GATE[..]
   };
   let access = located::ACCESS_GATE
      .get(ix)
      .inspect_err(|err| log::warn!("access gate: {err}, leaving it"))?;
   // SAFETY: Discord's own code, written from `DllMain` or the constructor
   // before it runs.
   match unsafe { image.write_code(access, allowed) } {
      Ok(()) => {
         log::info!("access gate: open");
         Ok(())
      },
      Err(err) => {
         log::error!("access gate: {err}");
         Err(err.to_string())
      },
   }
}

/// What opens beside the gate: message alerts a gated client drops, and on
/// macOS the webview stacking hCaptcha needs.
fn open_gate_extras(image: &Image<'static>, ix: &located::LazyIndex<'_>) {
   health::feature("notification_gate", || close_enforced(image, ix));
   // Linux's webviews have no frame to order under.
   #[cfg(target_os = "macos")]
   if !X86_CODE {
      health::feature("webview_pages", || keep_pages_over_frame(image, ix));
   }
}

/// Makes `client_access::enforced` answer false, so no check drops message
/// alerts for a gated account, notifications and their sounds included.
/// Builds that inline it get each inlined test's branch rewritten instead.
fn close_enforced(image: &Image<'static>, ix: &located::LazyIndex<'_>) {
   use phoenix_sigs::locate::{RETURN_FALSE, X86_RETURN_FALSE, apply_all};
   let answer: &[u8] = if X86_CODE { &X86_RETURN_FALSE } else { &RETURN_FALSE };
   let enforced = located::get("locate::access_enforced", || {
      phoenix_sigs::locate::access_enforced(ix).map(|func| func.start)
   });
   let written = enforced.map_or_else(
      |_| {
         located::get("locate::access_enforced_inline", || {
            phoenix_sigs::locate::access_enforced_inline(ix)
         })
         .map_err(|err| format!("{err}, message alerts stay off"))
         // SAFETY: each patch rewrites one branch, and a thread at it takes
         // either path, both of which Discord runs.
         .and_then(|patches| {
            unsafe { apply_all(image, &patches, true) }.map_err(|err| err.to_string())
         })
      },
      // SAFETY: as for the access function in `open_access_gate`.
      |at| unsafe { image.write_code(at, answer) }.map_err(|err| err.to_string()),
   );
   match written {
      Ok(()) => log::info!("access gate: not enforced, message alerts are on"),
      Err(err) => log::warn!("access gate: {err}"),
   }
}

/// Keeps macOS embedded webviews above `GPUIView` so mouse clicks reach
/// interactive modals like hCaptcha (release builds ignore
/// `LIBDISCORD_MAC_PAGES_OVER_FRAME`).
#[cfg(target_os = "macos")]
fn keep_pages_over_frame(image: &Image<'static>, ix: &located::LazyIndex<'_>) {
   use phoenix_sigs::locate::macos::PagesGate;

   let gate = match located::get("macos::pages_under_frame", || {
      phoenix_sigs::locate::macos::pages_under_frame(ix)
   }) {
      Ok(gate) => gate,
      Err(err) => {
         log::warn!("webview pages_under_frame: {err}, leaving it");
         return;
      },
   };
   let written = match &gate {
      // SAFETY: Discord's own code, written from the constructor before it runs.
      PagesGate::Func(func) => unsafe {
         image.write_code(*func, &phoenix_sigs::locate::RETURN_FALSE)
      },
      PagesGate::Loads(loads) => loads.iter().try_for_each(|load| {
         let zero = (0x5280_0000_u32 | u32::from(load.reg)).to_le_bytes();
         // SAFETY: as above, `mov w{reg}, #0` in place of the gate byte's `ldrb`.
         unsafe { image.write_code(load.at, &zero) }
      }),
   };
   match written {
      Ok(()) => log::info!("webview: pages_under_frame disabled @ {gate:x?}"),
      Err(err) => log::error!("webview pages_under_frame: {err}"),
   }
}

/// Hooks every gateway handler's entry directly on arm64: some hosts call a
/// handler directly past the registry (macOS deletes your own message that
/// way). Each stub passes its own trampoline in `x3` so events missing from the
/// registry still fall back to Discord's original handler.
#[cfg(arm64_desktop)]
fn route_direct_calls(image: &Image<'static>) {
   let detour = phoenix_runtime::gateway::entry_detour_with_fallback();
   let handlers = phoenix_runtime::gateway::handlers();
   let mut hooked = 0;
   for &handler in &handlers {
      // SAFETY: runs from `prepare` before Discord's threads; the fallback
      // stub passes `trampoline` in `x3` and preserves `x0..=x2`, and the
      // registry is pointed at the trampoline before anything can call either.
      match unsafe { image.hook_entry_with_fallback(handler, detour) } {
         Ok(trampoline) => {
            phoenix_runtime::gateway::call_handler_through(handler, trampoline);
            hooked += 1;
         },
         Err(err) => log::warn!("desktop: gateway handler {handler:#x} not hooked: {err}"),
      }
   }
   log::info!(
      "desktop: {hooked} of {} gateway handlers hooked for direct calls",
      handlers.len()
   );
}

/// Rewrites `build_expiry`'s state to its own "not expiring" path, so a build
/// past its 14-day window keeps connecting instead of dropping the gateway
/// and blocking on "Build expired".
fn remove_build_expiry(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match located::BUILD_EXPIRY.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("build expiry: {err}, leaving it");
         return;
      },
   };
   // The function's own "not expiring" tail, which reads nothing relative to
   // where it runs.
   let Some(never) = image.read(found.tail, found.len).map(<[u8]>::to_vec) else {
      log::warn!("build expiry: the tail at {:#x} is not mapped, leaving it", found.tail);
      return;
   };
   // SAFETY: Discord's own code, written from `DllMain` or the constructor
   // before it runs.
   match unsafe { image.write_code(found.state, &never) } {
      Ok(()) => log::info!("build expiry: off"),
      Err(err) => log::error!("build expiry: {err}"),
   }
}

impl Platform for Desktop {
   fn send(&self, request: &Request) -> Result<Response, FetchError> {
      fetch::send(request)
   }

   fn query(&self, database: &Path, sql: &str, args: &[String]) -> Result<Rows, StoreError> {
      phoenix_runtime::store::sqlite(database, sql, args)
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

   #[cfg(any(x86_desktop, target_os = "macos"))]
   fn mark_read(&self, guilds: &[u64]) -> Result<(), DiscordError> {
      read_state::mark_read(guilds)
   }

   fn front_account(&self) -> FrontAccount {
      // Discord's own record of the account switched to last, a file it
      // writes on every switch. Asking a client instead runs Discord's
      // command runner, which takes the store's lock and panics on a thread
      // already holding it for write, as a plugin's gateway hook does.
      let Some(state) = phoenix_runtime::state() else {
         return FrontAccount::NotReady;
      };
      phoenix_runtime::store::main_account(&state.files_dir())
         .and_then(|id| id.parse().ok())
         .map_or(FrontAccount::Untracked, FrontAccount::User)
   }

   fn mount_button(
      &self,
      _plugin: &str,
      slot: MountSlot,
      id: u64,
      button: &ButtonSpec,
   ) -> Result<(), UiRefusal> {
      let drawn = match slot {
         MountSlot::ComposerActions => buttons::hooked(),
         MountSlot::AccountActions => buttons::account_hooked(),
         MountSlot::HeaderActions => toolbar::ready(),
         MountSlot::ServerList => server_list::ready(),
         MountSlot::GifPicker => gif_picker::buttons_ready(),
      };
      if !drawn {
         return Err(UiRefusal::NotFoundInThisBuild);
      }
      MOUNTED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .insert(id, slot);
      self.update_button(id, button);
      Ok(())
   }

   fn update_button(&self, id: u64, button: &ButtonSpec) {
      const ACCENT: u32 = 0xFF58_65F2;
      // Danger looks like the account row's muted mic: a `status-danger` icon
      // on a box that darkens the panel by about 22% (measured, no Mana token
      // holds it).
      const DIMMED: u32 = 0x3800_0000;

      let slot = MOUNTED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .get(&id)
         .copied();
      let label = button.label.clone();
      let danger = button.style == ButtonStyle::Danger;
      let tint = if danger {
         Some(mana_theme::color_to_argb(
            mana_theme::read_token("status-danger")
               .unwrap_or_else(|| mana_theme::sunbird_palette().danger),
         ))
      } else {
         button.active.then_some(ACCENT)
      };
      let background = danger.then_some(DIMMED);
      match slot {
         Some(slot @ (MountSlot::ComposerActions | MountSlot::AccountActions)) => {
            let place = if slot == MountSlot::AccountActions {
               buttons::Place::Account
            } else {
               buttons::Place::Composer
            };
            let icon = button.icon.as_ref().and_then(icons::path);
            buttons::set(place, buttons::Button {
               id,
               label,
               tint,
               background,
               icon,
            });
         },
         Some(MountSlot::HeaderActions) => {
            let name = match &button.icon {
               Some(IconSpec::Mana(name)) => Some(name.as_str()),
               Some(IconSpec::Svg(_) | IconSpec::Url(_)) | None => None,
            };
            // The toolbar draws only Mana icons, so anything else shows the
            // plugin glyph.
            let icon = context_menu::map_icon(name).or_else(|| context_menu::map_icon(None));
            if let Some(icon) = icon {
               toolbar::set(id, icon, label, 0);
            }
         },
         Some(MountSlot::ServerList) => server_list::set(server_list::Button { id, label }),
         Some(MountSlot::GifPicker) => gif_picker::set_button(
            buttons::Button {
               id,
               label,
               tint,
               background,
               icon: button.icon.as_ref().and_then(icons::path),
            },
            button.menu.clone(),
         ),
         None => {},
      }
   }

   fn unmount(&self, id: u64) {
      let slot = MOUNTED
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(&id);
      match slot {
         Some(MountSlot::ComposerActions | MountSlot::AccountActions) => buttons::remove(&[id]),
         Some(MountSlot::HeaderActions) => toolbar::remove(id),
         Some(MountSlot::ServerList) => server_list::remove(&[id]),
         Some(MountSlot::GifPicker) => gif_picker::remove(id),
         None => folder_icons::remove(id),
      }
   }

   fn set_folder_icon(&self, id: u64, folder: u64, url: &str) -> Result<(), UiRefusal> {
      if folder_icons::set(id, folder, url) {
         Ok(())
      } else {
         Err(UiRefusal::NotFoundInThisBuild)
      }
   }

   fn add_shortcut(&self, id: u64, mut shortcut: ShortcutSpec) -> Result<(), UiRefusal> {
      shortcut.key = shortcuts::key_name(&shortcut.key).ok_or(UiRefusal::NotFoundInThisBuild)?;
      shortcuts::hold_wasm(id, shortcut);
      Ok(())
   }

   fn remove_shortcut(&self, id: u64) {
      shortcuts::release_wasm(id);
   }

   fn user_panels(&self) -> Result<(), UiRefusal> {
      if user_panel::hooked() {
         Ok(())
      } else {
         Err(UiRefusal::NotFoundInThisBuild)
      }
   }

   fn show_user_panel(&self, id: u64, panel: Option<&PanelSpec>) {
      let Some(panel) = panel else {
         user_panel::remove(&[id]);
         return;
      };
      user_panel::set(user_panel::Panel {
         id,
         image: panel.image.clone(),
         title: panel.title.clone(),
         subtitle: panel.subtitle.clone(),
         progress: panel.progress.as_ref().map(|progress| {
            user_panel::Progress {
               value: progress.value,
               start: progress.start.clone(),
               end:   progress.end.clone(),
            }
         }),
         buttons: panel
            .buttons
            .iter()
            .map(|button| {
               user_panel::Button {
                  id:     button.id,
                  label:  button.label.clone(),
                  icon:   button.icon.as_ref().and_then(icons::path),
                  active: button.active,
               }
            })
            .collect(),
      });
   }

   fn remove_user_panel(&self, id: u64) {
      user_panel::remove(&[id]);
   }

   fn open_page(&self, id: u64, page: &PageSpec) -> Result<(), UiRefusal> {
      if !modal::hooked() {
         return Err(UiRefusal::NotFoundInThisBuild);
      }
      let dismissed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
         PAGES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
         modal::recycle_sliders(id);
         phoenix_runtime::wasm_page_event(id, PageEvent::Dismissed);
      });
      let shown = modal::open_page_closing(page_modal(id, page), Some(dismissed));
      PAGES
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .insert(id, shown);
      Ok(())
   }

   fn update_page(&self, id: u64, page: &PageSpec) {
      let shown = PAGES
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .get(&id)
         .copied();
      if let Some(shown) = shown {
         modal::replace_page(shown, page_modal(id, page));
      }
   }

   fn close_page(&self, id: u64) {
      let shown = PAGES
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(&id);
      if let Some(shown) = shown {
         modal::close_page(shown);
      }
      modal::recycle_sliders(id);
   }

   fn take(&self, plugin: &str, tweak: Tweak) -> Result<Holding, UiRefusal> {
      let hold = match tweak {
         Tweak::HideFriendRequestCount => Hold::HiddenCount(Count::FriendRequests),
         Tweak::HideMessageRequestCount => Hold::HiddenCount(Count::MessageRequests),
         Tweak::KeepDmCalls => Hold::CallIdleOff(Timer::DmCall),
         Tweak::NoAfkMove => Hold::CallIdleOff(Timer::GuildAfk),
         Tweak::SaveAvatars => Hold::AvatarViewer,
         Tweak::FavoriteMedia => Hold::FavoriteMedia,
         Tweak::CollapseChannels => Hold::CollapsedChannels,
         Tweak::ExpandProfileRoles => Hold::ExpandRoles,
         Tweak::StayAfterForward => Hold::StayAfterForward,
         Tweak::OpenUnloadedUsers => Hold::OpenUnloadedUsers,
         Tweak::SuperReactions => Hold::SuperReactions,
         Tweak::SpotifyKeepPlayingInVoice => Hold::Spotify(spotify::Tweak::NoAutoPause),
         Tweak::SpotifyKeepActivityWhenIdle => Hold::Spotify(spotify::Tweak::IdleActivity),
         Tweak::UnlockStreamQuality => Hold::StreamQuality,
         Tweak::WheelLineHeight if cfg!(all(target_os = "linux", x86_desktop)) => {
            Hold::WheelLineHeight
         },
         Tweak::NativeTitlebar if cfg!(target_os = "linux") => Hold::NativeTitlebar,
         Tweak::NoAnimationMessageFade if cfg!(x86_desktop) => Hold::NoMessageFade,
         Tweak::CtrlEnterSend if cfg!(any(x86_desktop, target_os = "macos")) => Hold::CtrlEnterSend,
         Tweak::GifPaste => Hold::GifPaste,
         Tweak::QuickReactions(count) if (1..=reactions::MOST).contains(&count) => {
            Hold::QuickReactions(count)
         },
         Tweak::SoundVolume(percent) if percent <= 100 => Hold::SoundVolume(percent),
         Tweak::QuickReactions(_) | Tweak::SoundVolume(_) => return Err(UiRefusal::Failed),
         Tweak::NoHaptics
         | Tweak::WheelLineHeight
         | Tweak::NativeTitlebar
         | Tweak::NoAnimationMessageFade
         | Tweak::CtrlEnterSend => {
            return Err(UiRefusal::NotOnThisPlatform);
         },
         Tweak::NoF1 => Hold::NoF1,
      };
      holds::take(plugin, hold)
         .map(Holding::Tweak)
         .ok_or(UiRefusal::NotFoundInThisBuild)
   }

   fn hide(&self, plugin: &str, id: &str) -> Result<Holding, UiRefusal> {
      let hold = match id {
         "composer.gift" => Hold::HiddenGift,
         "dm.call" => Hold::HiddenCalls,
         _ => {
            let row = composer::Row::named(id).ok_or(UiRefusal::NotOnThisPlatform)?;
            Hold::HiddenRow(row)
         },
      };
      holds::take(plugin, hold)
         .map(Holding::Hidden)
         .ok_or(UiRefusal::NotFoundInThisBuild)
   }

   fn let_go(&self, holding: Holding) {
      match holding {
         Holding::Tweak(id) | Holding::Hidden(id) => holds::release(id),
      }
   }

   fn pickers(&self, picker: Picker, on: bool) {
      match picker {
         Picker::Emoji => emoji::unlock_wasm(on),
         Picker::Sticker => sticker::set_wasm(on),
      }
   }

   fn here(&self) -> Here {
      #[derive(serde::Deserialize)]
      struct Me {
         id: String,
      }

      #[derive(serde::Deserialize)]
      struct Selected {
         channel_id: String,
      }

      let Some(database) = phoenix_runtime::state()
         .and_then(|state| store::database(&state.files_dir()).ok())
      else {
         return Here::default();
      };
      #[cfg(any(x86_desktop, arm64_desktop))]
      let drawn = composer::input::drawn_channel();
      #[cfg(not(any(x86_desktop, arm64_desktop)))]
      let drawn = None::<u64>;
      let meta = |key| store::meta(&database, key).ok().flatten();
      Here {
         channel: drawn.map(|channel| channel.to_string()).or_else(|| {
            meta("selected")
               .and_then(|raw| serde_json::from_str::<Selected>(&raw).ok())
               .map(|selected| selected.channel_id)
         }),
         guild:   None,
         me:      meta("me")
            .and_then(|raw| serde_json::from_str::<Me>(&raw).ok())
            .map(|me| me.id),
      }
   }

   #[cfg(any(x86_desktop, arm64_desktop))]
   fn insert_composer(&self, text: &str) -> Result<(), UiRefusal> {
      composer::input::insert(self, text)
   }

   fn double_taps(&self, on: bool) -> Result<(), UiRefusal> {
      double_click::set_wasm_active(on);
      Ok(())
   }

   fn voice_joins(&self, on: bool) -> Result<(), UiRefusal> {
      #[cfg(any(x86_desktop, arm64_desktop))]
      {
         if on && !voice_join::ready() {
            return Err(UiRefusal::NotFoundInThisBuild);
         }
         voice_join::set_wasm_active(on);
         Ok(())
      }
      #[cfg(not(any(x86_desktop, arm64_desktop)))]
      {
         let _ = on;
         Err(UiRefusal::NotOnThisPlatform)
      }
   }

   fn command_added(
      &self,
      command: &phoenix_runtime::WasmCommand,
   ) -> Result<(), phoenix_runtime::CommandRefusal> {
      commands::add_wasm(command)
   }

   fn command_removed(&self, id: u64) {
      commands::remove_wasm(id);
   }

   fn themes(&self) -> Result<Vec<ThemeInfo>, LookError> {
      if !gpui_theme::is_supported() {
         return Err(LookError::NotOnThisPlatform);
      }
      Ok(gpui_theme::list(&looks::themes_dir())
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
      let owner = looks::Owner::Wasm(id);
      match look {
         Look::ThemeFile(file) => looks::apply_file(owner, file).map_err(LookError::Failed),
         Look::ThemeCss(css) => {
            if !gpui_theme::is_supported() {
               return Err(LookError::NotOnThisPlatform);
            }
            looks::set_css(owner, css)
               .then_some(())
               .ok_or_else(|| LookError::Failed("the CSS sets no supported tokens".to_owned()))
         },
         Look::Fonts { main, mono } => {
            if !gpui_font::is_supported() {
               return Err(LookError::NotOnThisPlatform);
            }
            looks::set_fonts(owner, main, mono);
            Ok(())
         },
      }
   }

   fn drop_look(&self, id: u64) {
      looks::release(&looks::Owner::Wasm(id));
   }

   fn open_themes_folder(&self) -> Result<(), LookError> {
      let dir = looks::themes_dir();
      std::thread::spawn(move || gpui_theme::open_dir(&dir));
      Ok(())
   }

   fn font_families(&self) -> Result<Vec<String>, LookError> {
      if !gpui_font::is_supported() {
         return Err(LookError::NotOnThisPlatform);
      }
      Ok(gpui_font::families())
   }

   fn restart(&self) -> Result<(), LookError> {
      recovery::restart().map_err(LookError::Failed)
   }

   fn drawn_message(&self, id: u64) -> Option<Arc<str>> {
      rows::json(id)
   }

   fn native_query(&self, what: &str) -> Option<String> {
      #[cfg(target_os = "linux")]
      if let Some(target) = what.strip_prefix("window-input:") {
         return shortcuts::linux::query_window_input(target);
      }
      match what {
         "draw-hooked" => Some(gpui_theme::draw_hooked().to_string()),
         "frames" => Some(frames::available().to_string()),
         _ => None,
      }
   }

   fn request_frames(&self) {
      Os::request_frames();
   }

   fn animate_frames(&self, on: bool) -> bool {
      frames::set_animating(on)
   }

   fn present_again(&self, pace_with_display: bool) {
      frames::present_again(pace_with_display);
   }

   fn copy(&self, text: &str) -> Result<(), UiRefusal> {
      phoenix_ui_desktop::copy(text).map_err(|err| {
         log::warn!("copy: {err}");
         UiRefusal::Failed
      })
   }

   fn open_url(&self, url: &str) -> Result<(), UiRefusal> {
      phoenix_ui_desktop::open_url(url).map_err(|err| {
         log::warn!("open {url}: {err}");
         UiRefusal::Failed
      })
   }

   fn init(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
      ctx.store_userdata(js::Desktop::default())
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
      // The console holds every permission, so it gets this too.
      if permissions.allows(Permission::Native) {
         api.set("native", js::native::object(ctx)?)?;
      }
      js::ui::desktop_patch_api(ctx, plugin, api, messages)
   }

   fn unload(&self, ctx: &Ctx<'_>, plugin: &str) {
      js::unload(ctx, plugin);
   }

   fn staff(&self, image: &'static Image<'static>) {
      staff::start(image);
   }

   fn gateway(&self, store: *mut c_void) {
      // SAFETY: every registry handler takes the store state first, and this
      // runs inside one.
      unsafe { staff::apply(store) };
   }

   fn deliver(&self, event: &str, data: &str, expires: Instant) {
      gateway_send::inject_raw(event, data, expires);
   }

   fn started(&self, _first_run: bool, _plugins: &[String]) {
      // The start thread usually gets here before Discord's first frame, so a
      // hidden saved theme doesn't flash.
      looks::seed_themes();
      looks::follow_theme_plugins();
      let Some(state) = phoenix_runtime::state() else {
         return;
      };
      let _ = std::fs::create_dir_all(state.plugins_dir());
      // Any local process could reach the shell's `/eval` and the session, so
      // it only listens once DevTools is opened, and only for holders of this
      // start's token. `SUNBIRD_DEVTOOLS` starts it at launch, for `dev.ps1`.
      remote::require_token(&state.plugins_dir().with_file_name("debug-shell-token"));
      if std::env::var_os("SUNBIRD_DEVTOOLS").is_some() {
         start_shell();
      }
      phoenix_ui_desktop::start_tray(phoenix_ui_desktop::TrayConfig {
         devtools_url:     Arc::new(start_shell),
         plugins_dir:      state.plugins_dir(),
         on_reload_all:    Some(Arc::new(phoenix_runtime::reload_all)),
         on_check_updates: Some(Arc::new(phoenix_runtime::update::check_now)),
         on_safe_restart:  Some(Arc::new(safe_mode::restart_without_plugins)),
      });
      if let Some(reason) = safe_mode::reason() {
         let why = match reason {
            safe_mode::Reason::Asked => "You restarted without plugins.",
            safe_mode::Reason::Unclean => "Discord crashed or froze twice in a row.",
         };
         phoenix_ui_desktop::notify(
            "Kittycord safe mode",
            Some(&format!(
               "{why} Plugins are off for this start. Restart Discord to load them again."
            )),
         );
      } else {
         let ready_body = format!(
            "Open User Settings -> Kittycord, or press {} for DevTools",
            phoenix_ui_desktop::DEVTOOLS_SHORTCUT
         );
         if phoenix_runtime::first_time("ready-notice", &ready_body) {
            phoenix_ui_desktop::notify("Kittycord ready", Some(&ready_body));
         }
      }
      std::thread::spawn(discord_version::check);
      match phoenix_ui_desktop::claim_links() {
         Ok(()) | Err(phoenix_ui_desktop::Error::Unsupported) => {},
         Err(err) => log::info!("discord links stay with Discord: {err}"),
      }
      match phoenix_ui_desktop::claim_startup() {
         Ok(()) | Err(phoenix_ui_desktop::Error::Unsupported) => {},
         Err(err) => log::info!("discord startup stays with Discord: {err}"),
      }
      // Read before an update this start installs replaces what it compares.
      let _ = managed::applied();
      let config = config::load();
      if config.auto_update {
         std::thread::spawn(|| {
            phoenix_runtime::update::check_and_notify();
            recovery::refresh_launcher();
         });
      }
      if std::env::var_os("KITTYCORD_TEST_TOPBAR").is_some() {
         std::thread::spawn(|| {
            notices::show_when_ready_top(
               notices::Notice {
                  accent: Some(0xFFFF_7EB6),
                  duration: None,
                  actions: vec![notices::NoticeAction::new(
                     "Restart",
                     true,
                     restart_after_update,
                  )],
                  ..notices::Notice::plain(
                     "Kittycord",
                     "Kittycord update available",
                     Some("Kittycord 2026.12.11 (restart to update)"),
                  )
               },
               std::time::Duration::from_secs(60),
            );
         });
      }
      if !health::snapshot().critical_failures().is_empty() {
         recovery::start();
      } else if !config.onboarded {
         onboarding::start();
      }
   }

   fn plugins_changed(&self) {
      looks::follow_theme_plugins();
      backdrop::check_soon();
   }

   fn backdrop_changed(&self) {
      backdrop::changed();
   }

   fn refresh(&self) {
      settings::refresh();
   }

   fn toast(&self, message: &str) {
      phoenix_ui_desktop::toast(message);
   }

   fn banner(
      &self,
      plugin: &str,
      title: &str,
      body: Option<&str>,
      sticky: bool,
      picture: Option<phoenix_runtime::BannerPicture<'_>>,
   ) {
      let shown = notices::show(notices::Notice {
         source:    plugin.to_owned(),
         title:     title.to_owned(),
         body:      body.map(str::to_owned),
         accent:    None,
         duration:  (!sticky).then_some(notices::DURATION),
         pressable: false,
         picture:   picture.map(|picture| {
            notices::Picture {
               url:   picture.url.to_owned(),
               round: picture.round,
            }
         }),
         actions:   Vec::new(),
      });
      if shown.is_none() {
         phoenix_ui_desktop::notify(title, body);
      }
   }

   fn notify(&self, notice: Notice<'_>) {
      match notice {
         Notice::UpdateAvailable(update) => {
            let mut parts = Vec::new();
            if let Some(version) = &update.loader {
               if let Some(why) = managed::kept(version)
                  && !loader_is_installed(version)
               {
                  parts.push(format!(
                     "Kittycord {version} did not apply: {}",
                     why.describe()
                  ));
               } else {
                  let hint = if loader_is_installed(version) {
                     "restart to apply"
                  } else if recovery::installs_loader() {
                     "apply in Kittycord Settings"
                  } else {
                     "restart to update"
                  };
                  parts.push(format!("Kittycord {version} ({hint})"));
               }
            }
            if !update.plugins.is_empty() {
               parts.push(format!("plugins: {}", update.plugins.join(", ")));
            }
            let body = if parts.is_empty() {
               "Open Settings -> Kittycord".to_owned()
            } else {
               parts.join(" · ")
            };
            let restart = update
               .loader
               .as_deref()
               .is_some_and(|version| managed::kept(version).is_none());
            let actions = if restart {
               vec![notices::NoticeAction::new("Restart", true, restart_after_update)]
            } else {
               Vec::new()
            };
            let notice = notices::Notice {
               accent: Some(0xFFFF_7EB6),
               duration: None,
               actions,
               ..notices::Notice::plain("Kittycord", "Kittycord update available", Some(&body))
            };
            let shown = if restart {
               notices::show_when_ready_top(notice, std::time::Duration::from_secs(60))
            } else {
               notices::show_when_ready(notice, std::time::Duration::from_secs(60))
            };
            if shown.is_none() {
               phoenix_ui_desktop::notify("Kittycord update available", Some(&body));
            }
         },
         Notice::PluginsUpdated(names) if !names.is_empty() => {
            let body = format!("Reloaded: {}", names.join(", "));
            phoenix_ui_desktop::notify("Plugins updated", Some(&body));
         },
         Notice::PluginsUpdated(_) => {},
      }
   }

   fn loader_updates(&self) -> phoenix_runtime::update::LoaderUpdates {
      managed::loader().updates()
   }

   fn discord_build(&self) -> Option<DiscordBuild> {
      discord_version::installed().map(|build| DiscordBuild {
         build,
         distro: discord_pins::KEY,
      })
   }

   fn update_loader(
      &self,
      slot: phoenix_runtime::update::Slot,
      version: &str,
      update: &phoenix_runtime::update::Update,
   ) {
      let msg = install_update(&slot, version, update).unwrap_or_else(|msg| {
         log::error!("loader update: {msg}");
         format!("Loader update failed: {msg}")
      });
      slot.finish(Some(msg.clone()));
      phoenix_ui_desktop::toast(&msg);
   }

   fn route(&self, request: &remote::Request) -> Option<remote::Reply> {
      let html = || {
         (
            "200 OK",
            "text/html; charset=utf-8",
            phoenix_ui_desktop::DASHBOARD_HTML.as_bytes().to_vec(),
         )
      };
      match (request.method.as_str(), request.path.as_str()) {
         ("GET", "/ui") => Some(html()),
         ("GET", "/") if request.accept.contains("text/html") => Some(html()),
         ("POST", "/ui/devtools") => {
            phoenix_ui_desktop::open_devtools();
            Some(remote::ok_json(&Done::Started))
         },
         ("POST", "/ui/choose") => Some(dialog(&request.body, false)),
         ("POST", "/ui/sheet") => Some(dialog(&request.body, true)),
         ("GET", "/health") => {
            Some(remote::ok_json(&HealthReply {
               patches:        health::snapshot().patches,
               window_seen:    modal::window_seen(),
               modal_rendered: modal::rendered(),
            }))
         },
         ("GET", "/themes/tokens") => {
            let names = remote::query_param(&request.query, "names").and_then(|raw| {
               let list: Vec<String> = raw
                  .split(',')
                  .map(|part| part.trim().to_owned())
                  .filter(|part| !part.is_empty())
                  .collect();
               (!list.is_empty()).then_some(list)
            });
            Some(remote::ok_json(&mana_theme::debug_tokens(names.as_deref())))
         },
         ("POST", "/themes/reload") => {
            #[derive(serde::Serialize)]
            struct ReloadReply {
               reloaded: bool,
               active:   bool,
            }
            if mana_theme::is_supported() {
               match mana_theme::reload_active() {
                  Ok(reloaded) => {
                     Some(remote::ok_json(&ReloadReply {
                        reloaded: reloaded.is_some(),
                        active:   reloaded.unwrap_or(false),
                     }))
                  },
                  Err(err) => Some(remote::err("400 Bad Request", &err)),
               }
            } else {
               Some(remote::err(
                  "503 Service Unavailable",
                  "themes are not supported on this build",
               ))
            }
         },
         ("GET", "/themes/quick-css") => {
            #[derive(serde::Serialize)]
            struct QuickCssReply {
               quick_css: String,
            }
            Some(remote::ok_json(&QuickCssReply {
               quick_css: mana_theme::quick_css(),
            }))
         },
         ("POST", "/themes/quick-css") => {
            #[derive(serde::Deserialize)]
            struct QuickCssBody {
               css: String,
            }
            #[derive(serde::Serialize)]
            struct QuickCssSaved {
               saved: bool,
            }
            if !mana_theme::is_supported() {
               return Some(remote::err(
                  "503 Service Unavailable",
                  "themes are not supported on this build",
               ));
            }
            let Ok(parsed) = serde_json::from_slice::<QuickCssBody>(&request.body) else {
               return Some(remote::err(
                  "400 Bad Request",
                  "expected JSON body {\"css\": \"...\"}",
               ));
            };
            match mana_theme::set_quick_css(&parsed.css) {
               Ok(()) => Some(remote::ok_json(&QuickCssSaved { saved: true })),
               Err(err) => Some(remote::err("409 Conflict", &err)),
            }
         },
         (m, p) if p.starts_with("/themes/elements") => elements_route(m, p, &request.body),
         #[cfg(all(target_os = "macos", debug_assertions))]
         ("GET", "/ui/screen") => Some(screen()),
         #[cfg(all(target_os = "macos", debug_assertions))]
         ("POST", "/ui/input") => Some(input(&request.body)),
         _ => None,
      }
   }

   fn routes(&self) -> &'static str {
      if cfg!(all(target_os = "macos", debug_assertions)) {
         ", GET /ui, POST /ui/devtools, POST /ui/{choose,sheet}, GET /health, GET /themes/tokens, \
          GET /themes/elements, POST /themes/elements, POST /themes/elements/light, \
          POST /themes/reload, GET /themes/quick-css, \
          POST /themes/quick-css, GET /ui/screen, POST /ui/input"
      } else {
         ", GET /ui, POST /ui/devtools, POST /ui/{choose,sheet}, GET /health, GET /themes/tokens, \
          GET /themes/elements, POST /themes/elements, POST /themes/elements/light, \
          POST /themes/reload, GET /themes/quick-css, \
          POST /themes/quick-css"
      }
   }

   fn about(&self) -> Vec<(&'static str, String)> {
      let health = health::snapshot();
      let failed = health
         .critical_failures()
         .into_iter()
         .chain(health.feature_failures())
         .map(|patch| patch.name)
         .collect::<Vec<_>>();
      let patches = if failed.is_empty() {
         format!("all {} ok", health.patches.len())
      } else {
         format!(
            "{} of {} failed: {}",
            failed.len(),
            health.patches.len(),
            failed.join(", ")
         )
      };
      let mut info = vec![
         ("System", format!("{} ({})", Os::system(), std::env::consts::ARCH)),
         (
            "Discord",
            discord_version::installed().unwrap_or_else(|| "unknown".to_owned()),
         ),
         ("Patches", patches),
      ];
      if config::load().developer_mode {
         info.push(("Kittycord developer mode", "on".to_owned()));
      }
      info
   }

   fn choose(
      &self,
      title: Option<&str>,
      message: Option<&str>,
      options: &[ChoiceSpec],
   ) -> Result<Option<u32>, UiRefusal> {
      let body = message.map(|text| {
         modal::ModalSection::Text {
            title: None,
            text:  text.to_owned(),
         }
      });
      let items = options
         .iter()
         .map(|option| {
            modal::ChoiceOption {
               label:  option.label.clone(),
               danger: option.danger,
            }
         })
         .collect();
      let title = title.unwrap_or("Kittycord").to_owned();
      let picked = modal::ask(title, body, items, Duration::from_secs(600));
      Ok(u32::try_from(picked).ok())
   }

   fn page_control(&self, control: PageControl) -> Result<(), UiRefusal> {
      let drawn = match control {
         PageControl::Segmented => gpui::hosted::has_segmented(),
         PageControl::Progress => gpui::hosted::has_progress(),
         PageControl::Slider => gpui::hosted::has_slider() && modal::has_entities(),
         PageControl::Radio => gpui::hosted::has_radio(),
         PageControl::Checkbox => gpui::hosted::has_checkbox(),
         PageControl::Badge => gpui::hosted::has_badge(),
      };
      if drawn && modal::hooked() && gpui::supports_push_any() {
         Ok(())
      } else {
         Err(UiRefusal::NotFoundInThisBuild)
      }
   }

   fn action_added(&self, action: &WasmAction) -> Result<(), UiRefusal> {
      if !context_menu::supports(action.target) {
         return Err(UiRefusal::NotOnThisPlatform);
      }
      context_menu::wasm_added(action);
      Ok(())
   }

   fn action_removed(&self, action: &WasmAction) {
      context_menu::wasm_removed(action.id);
   }

   fn gif_action_added(&self, action: &WasmGifAction) -> Result<(), UiRefusal> {
      gif_menu::added(action)
   }

   fn gif_action_removed(&self, action: &WasmGifAction) {
      gif_menu::removed(action.id);
   }

   fn completions_added(&self, rows: WasmCompletions) -> Result<(), UiRefusal> {
      completions::added(rows)
   }

   fn completions_removed(&self, id: u64) {
      completions::removed(id);
   }

   fn decorator_added(&self, decorator: &WasmDecorator) {
      redecorate(decorator.decoration, None);
   }

   fn decorator_removed(&self, decorator: &WasmDecorator) {
      redecorate(decorator.decoration, None);
   }

   fn tab_added(&self, tab: &WasmTab) -> Result<(), UiRefusal> {
      context_menu::tab_added(tab);
      Ok(())
   }

   fn tab_removed(&self, tab: &WasmTab) {
      context_menu::tab_removed(tab.id);
   }

   fn show_tab(
      &self,
      _tab: &WasmTab,
      _user: u64,
      id: u64,
      page: &PageSpec,
   ) -> Result<(), UiRefusal> {
      self.open_page(id, page)
   }

   fn redecorate(&self, decorator: &WasmDecorator, id: Option<u64>) {
      redecorate(decorator.decoration, id);
   }
}

/// Forgets what was drawn at `decoration` for `id`, or for every item.
fn redecorate(decoration: Decoration, id: Option<u64>) {
   match decoration {
      Decoration::MessageContent
      | Decoration::MessageHeader
      | Decoration::MessageContentMarkup
      | Decoration::MessageText => accessories::redecorate(id),
      Decoration::ServerTooltip => server_tooltip::redecorate(id),
      Decoration::ProfileSection => {},
      Decoration::DmHeader => {
         #[cfg(x86_desktop)]
         dm_tag::redecorate();
      },
      Decoration::MemberName
      | Decoration::AuthorName
      | Decoration::ChannelStart
      | Decoration::ChannelEnd => {
         if let Some(place) = members::Place::of(decoration) {
            place.decorations().redecorate(id);
         }
      },
   }
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn screen() -> remote::Reply {
   phoenix_ui_desktop::input::screenshot().map_or_else(
      || remote::err("503 Service Unavailable", "no window to capture"),
      |png| ("200 OK", "image/png", png),
   )
}

/// One input for `POST /ui/input`, in points from the window's top left.
#[cfg(all(target_os = "macos", debug_assertions))]
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Input {
   Click {
      x:     f64,
      y:     f64,
      #[serde(default)]
      count: u8,
      #[serde(default)]
      right: bool,
   },
   Scroll {
      x:  f64,
      y:  f64,
      #[serde(default)]
      dx: i32,
      dy: i32,
   },
   Text {
      text: String,
   },
   Key {
      key:  KeyName,
      #[serde(default)]
      mods: Vec<Modifier>,
   },
}

#[cfg(all(target_os = "macos", debug_assertions))]
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Modifier {
   Shift,
   Control,
   Option,
   Command,
}

/// A named key, or one character like `"k"`.
#[cfg(all(target_os = "macos", debug_assertions))]
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum KeyName {
   Named(NamedKey),
   Char(char),
}

#[cfg(all(target_os = "macos", debug_assertions))]
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum NamedKey {
   Return,
   Tab,
   Escape,
   Backspace,
   Delete,
   Left,
   Right,
   Down,
   Up,
   Home,
   End,
   PageUp,
   PageDown,
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn input(body: &[u8]) -> remote::Reply {
   use phoenix_ui_desktop::input::{
      Key,
      modifier,
   };
   let Ok(input) = serde_json::from_slice::<Input>(body) else {
      return remote::err(
         "400 Bad Request",
         "expected a click, scroll, text or key input",
      );
   };
   let done = match input {
      Input::Click { x, y, count, right } => phoenix_ui_desktop::input::click(x, y, count, right),
      Input::Scroll { x, y, dx, dy } => phoenix_ui_desktop::input::scroll(x, y, dx, dy),
      Input::Text { text } => phoenix_ui_desktop::input::type_text(&text),
      Input::Key { key, mods } => {
         let key = match key {
            KeyName::Char(char) => Key::Char(char),
            KeyName::Named(named) => {
               match named {
                  NamedKey::Return => Key::Return,
                  NamedKey::Tab => Key::Tab,
                  NamedKey::Escape => Key::Escape,
                  NamedKey::Backspace => Key::Backspace,
                  NamedKey::Delete => Key::Delete,
                  NamedKey::Left => Key::Left,
                  NamedKey::Right => Key::Right,
                  NamedKey::Down => Key::Down,
                  NamedKey::Up => Key::Up,
                  NamedKey::Home => Key::Home,
                  NamedKey::End => Key::End,
                  NamedKey::PageUp => Key::PageUp,
                  NamedKey::PageDown => Key::PageDown,
               }
            },
         };
         let flags = mods.into_iter().fold(0, |flags, held| {
            flags
               | match held {
                  Modifier::Shift => modifier::SHIFT,
                  Modifier::Control => modifier::CONTROL,
                  Modifier::Option => modifier::OPTION,
                  Modifier::Command => modifier::COMMAND,
               }
         });
         phoenix_ui_desktop::input::press(key, flags)
      },
   };
   if done {
      remote::ok_json(&Done::Started)
   } else {
      remote::err("503 Service Unavailable", "no window to send input to")
   }
}

/// Opens a native choose or sheet dialog for the dashboard and blocks this
/// request's thread until it is answered.
/// Starts the debug shell if it isn't running and returns the `DevTools` URL.
fn start_shell() -> String {
   remote::set_flag(true);
   remote::ensure_started();
   remote::dashboard_url()
}

/// The debug shell's `/themes/elements` routes.
fn elements_route(method: &str, path: &str, body: &[u8]) -> Option<remote::Reply> {
   match (method, path) {
      ("GET", "/themes/elements") => Some(remote::ok_json(&elements::recorded())),
      ("POST", "/themes/elements") => Some(record_elements(body)),
      ("POST", "/themes/elements/light") => Some(light_elements(body)),
      _ => None,
   }
}

/// Starts or stops recording the IDs of the containers Discord lays out.
fn record_elements(body: &[u8]) -> remote::Reply {
   #[derive(serde::Deserialize)]
   struct RecordBody {
      record: bool,
      #[serde(default)]
      reset:  bool,
   }
   let Ok(body) = serde_json::from_slice::<RecordBody>(body) else {
      return remote::err(
         "400 Bad Request",
         "expected JSON body {\"record\": true, \"reset\": false}",
      );
   };
   remote::ok_json(&elements::record(body.record, body.reset))
}

/// Paints over the containers at an ID path, or stops with none.
fn light_elements(body: &[u8]) -> remote::Reply {
   #[derive(serde::Deserialize)]
   struct LightBody {
      path: Option<Vec<String>>,
   }
   let Ok(body) = serde_json::from_slice::<LightBody>(body) else {
      return remote::err("400 Bad Request", "expected JSON body {\"path\": [\"id\", ...] or null}");
   };
   remote::ok_json(&elements::light(body.path))
}

fn dialog(body: &[u8], sheet: bool) -> remote::Reply {
   let Ok(request) = serde_json::from_slice::<DialogRequest>(body) else {
      return remote::err("400 Bad Request", "expected a JSON dialog request");
   };
   let options = request
      .options
      .unwrap_or_default()
      .into_iter()
      .map(|item| {
         match item {
            DialogItem::Label(label) => {
               modal::ChoiceOption {
                  label,
                  danger: false,
               }
            },
            DialogItem::Item { label, danger } => modal::ChoiceOption { label, danger },
         }
      })
      .collect::<Vec<_>>();
   let content = if sheet {
      request.text.map(|text| {
         modal::ModalSection::Code {
            title: None,
            text,
            monospace: request.monospace.unwrap_or_default(),
            highlight: request.highlight.unwrap_or_default(),
         }
      })
   } else {
      request
         .message
         .map(|text| modal::ModalSection::Text { title: None, text })
   };
   if content.is_none() && options.is_empty() {
      return remote::err(
         "400 Bad Request",
         if sheet {
            "a sheet needs text"
         } else {
            "a choose dialog needs a message or options"
         },
      );
   }
   let title = request.title.unwrap_or_else(|| "Kittycord".to_owned());
   let index = modal::ask(title, content, options, Duration::from_secs(120));
   remote::ok_json(&DialogAnswer { index })
}

// Only record successful in-app installs. The launcher's version file can
// disagree with the loader on disk after a failed replacement.
static INSTALLED_UPDATE: Mutex<Option<InstalledUpdate>> = Mutex::new(None);

struct InstalledUpdate {
   version: String,
   staged:  Option<phoenix_runtime::update::Update>,
}

impl InstalledUpdate {
   fn ready_for(&self, update: &phoenix_runtime::update::Update) -> bool {
      self.staged.as_ref().is_some_and(|staged| {
         staged.loader == update.loader
            && update.plugin_crcs.iter().all(|(name, crc)| {
               staged.plugin_crcs.get(name) == Some(crc)
                  && staged.wasm.contains(name) == update.wasm.contains(name)
            })
      })
   }
}

fn loader_is_installed(version: &str) -> bool {
   INSTALLED_UPDATE
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .is_some_and(|installed| installed.version.as_str() >= version)
}

fn update_is_staged(update: &phoenix_runtime::update::Update) -> bool {
   INSTALLED_UPDATE
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .is_some_and(|installed| installed.ready_for(update))
}

fn restart_after_update() {
   let Some(slot) = phoenix_runtime::update::begin("Restarting Kittycord...") else {
      return;
   };
   std::thread::spawn(move || {
      if let Err(err) = recovery::restart() {
         let msg = format!("Couldn't restart Kittycord: {err}");
         slot.finish(Some(msg.clone()));
         phoenix_ui_desktop::toast(&msg);
      }
   });
}

fn install_update(
   slot: &phoenix_runtime::update::Slot,
   version: &str,
   update: &phoenix_runtime::update::Update,
) -> Result<String, String> {
   use phoenix_runtime::update;

   let ready = format!("Updated to Kittycord {version}. Restart Kittycord to apply.");
   if update_is_staged(update) {
      return Ok(ready);
   }
   if !loader_is_installed(version) {
      // The new loader runs with the Discord its release pins, which the
      // restart installs together with it.
      #[cfg(any(windows, target_os = "linux"))]
      discord_update::stage_for_loader(&|step| slot.step(step))?;
      slot.step(format!("Downloading Kittycord {version}..."));
      recovery::install_loader(version, update)?;
      *INSTALLED_UPDATE
         .lock()
         .unwrap_or_else(PoisonError::into_inner) = Some(InstalledUpdate {
         version: version.to_owned(),
         staged:  None,
      });
   }

   slot.step("Staging plugin updates...");
   // Staging replaces the previous batch, so its record is no longer valid
   // even if the new batch fails partway through.
   if let Some(installed) = INSTALLED_UPDATE
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_mut()
   {
      installed.staged = None;
   }
   let failed_plugins = update::stage_plugins(version, update);
   Ok(if failed_plugins.is_empty() {
      if let Some(installed) = INSTALLED_UPDATE
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .as_mut()
      {
         installed.staged = Some(update.clone());
      }
      ready
   } else {
      format!(
         "Updated loader to Kittycord {version}, but failed to stage {} plugin(s) ({}). Restart \
          Kittycord to apply.",
         failed_plugins.len(),
         failed_plugins.join("; ")
      )
   })
}
