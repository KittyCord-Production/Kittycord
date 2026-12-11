//! Desktop UI host primitives for Phoenix (Windows / macOS / Linux).
//!
//! Desktop Phoenix renders natively in Rust with GPUI rather than Android's
//! serialized UI-op bridge (`phoenix-ui-mobile`). This crate owns the
//! desktop-side UI interactions: clipboard, opening URLs, the system tray,
//! native notifications, and the `DevTools` page served over localhost.
//!
//! Each OS implements `DesktopHost`; everything above it is shared here.

#[cfg(target_os = "linux")] mod linux;
#[cfg(target_os = "macos")] mod macos;
#[cfg(windows)] mod webview;
#[cfg(windows)] pub use webview::alt_gr_down;
#[cfg(windows)] mod windows;

use std::{
   path::PathBuf,
   sync::{
      Arc,
      OnceLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

#[cfg(target_os = "linux")] use linux::Host as Os;
#[cfg(target_os = "macos")] use macos::Host as Os;
#[cfg(target_os = "macos")] pub use macos::input;
#[cfg(target_os = "macos")] pub use macos::redraw_windows;
#[cfg(windows)] use windows::Host as Os;

/// Self-contained HTML/JS/CSS companion dashboard for Desktop settings,
/// plugin management, catalog installs, OTA updates, and JS console.
pub const DASHBOARD_HTML: &str = include_str!("dashboard.html");

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("desktop ui: {message}")]
   Platform { message: String },
   #[error("desktop ui: unsupported on this target")]
   Unsupported,
}

/// Configuration and runtime callbacks for the desktop system tray.
pub struct TrayConfig {
   /// Starts the debug shell if it isn't running and returns the `DevTools`
   /// URL.
   pub devtools_url:     Arc<dyn Fn() -> String + Send + Sync>,
   pub plugins_dir:      PathBuf,
   pub on_reload_all:    Option<Arc<dyn Fn() + Send + Sync>>,
   pub on_check_updates: Option<Arc<dyn Fn() + Send + Sync>>,
   /// Restarts Discord with every plugin off for one start.
   pub on_safe_restart:  Option<Arc<dyn Fn() + Send + Sync>>,
}

/// What the tray menu offers, the same on every OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
   not(any(windows, target_os = "linux", target_os = "macos")),
   allow(dead_code, reason = "no tray backend on this target")
)]
enum TrayAction {
   OpenDevtools,
   ReloadAll,
   CheckUpdates,
   CopyUrl,
   OpenPlugins,
   SafeRestart,
}

impl TrayAction {
   /// The menu in order, `None` for a separator.
   #[cfg_attr(
      not(any(target_os = "linux", target_os = "macos", test)),
      expect(
         dead_code,
         reason = "the Windows menu has its own labels with hotkey hints"
      )
   )]
   const MENU: [Option<Self>; 9] = [
      Some(Self::OpenDevtools),
      None,
      Some(Self::ReloadAll),
      Some(Self::CheckUpdates),
      None,
      Some(Self::CopyUrl),
      Some(Self::OpenPlugins),
      None,
      Some(Self::SafeRestart),
   ];

   #[cfg_attr(
      not(any(target_os = "linux", target_os = "macos", test)),
      expect(
         dead_code,
         reason = "the Windows menu has its own labels with hotkey hints"
      )
   )]
   const fn label(self) -> &'static str {
      match self {
         Self::OpenDevtools => "Open DevTools",
         Self::ReloadAll => "Reload All Plugins",
         Self::CheckUpdates => "Check for Updates",
         Self::CopyUrl => "Copy DevTools URL",
         Self::OpenPlugins => "Open Plugins Folder",
         Self::SafeRestart => "Restart Without Plugins",
      }
   }

   #[cfg_attr(
      not(any(windows, target_os = "linux", target_os = "macos")),
      allow(dead_code, reason = "no tray backend on this target")
   )]
   fn run(self) {
      let Some(config) = config() else {
         return;
      };
      match self {
         Self::OpenDevtools => open_devtools(),
         Self::ReloadAll => {
            if let Some(reload) = &config.on_reload_all {
               reload();
            }
         },
         Self::CheckUpdates => {
            if let Some(check) = &config.on_check_updates {
               check();
            }
         },
         Self::SafeRestart => {
            if let Some(restart) = config.on_safe_restart.clone() {
               // Restarting exits the process, so it runs off the menu's
               // thread.
               std::thread::spawn(move || restart());
            }
         },
         Self::CopyUrl => {
            let url = (config.devtools_url)();
            if copy(&url).is_ok() {
               Os::notify("Kittycord", &format!("Copied {url}"));
            }
         },
         Self::OpenPlugins => {
            let _ = std::fs::create_dir_all(&config.plugins_dir);
            if let Err(err) = Os::open(&config.plugins_dir.to_string_lossy()) {
               log::warn!("tray: could not open the plugins folder: {err}");
            }
         },
      }
   }
}

/// What the OS's notifications can show beyond a title and body. Whatever is
/// missing falls back to Sunbird's own pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyCaps {
   /// Buttons, whose presses reach [`set_notification_handler`]'s handler.
   pub actions:  bool,
   /// A progress bar updated in place.
   pub progress: bool,
}

/// A notification with buttons. A later one with the same `tag` replaces it,
/// and a press reaches the handler with the tag and the button's id.
pub struct Ask<'a> {
   pub tag:     &'a str,
   pub title:   &'a str,
   pub body:    &'a str,
   /// Each button's id and label.
   pub buttons: &'a [(&'a str, &'a str)],
}

/// A progress notification, updated in place by later ones with its `tag`.
pub struct Progress<'a> {
   pub tag:      &'a str,
   pub title:    &'a str,
   /// What is done so far, like `97 of 230 MB`.
   pub status:   &'a str,
   /// From 0 to 1.
   pub fraction: f32,
   /// A button's id and label, like a cancel, where the OS shows one beside
   /// the bar.
   pub button:   Option<(&'a str, &'a str)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
   Disabled,
   Normal,
   /// Start in the system tray on Windows.
   Minimized,
}

/// The OS primitives a desktop backend provides. The defaults are what a
/// target without a backend gets.
trait DesktopHost {
   fn copy(_text: &str) -> Result<(), Error> {
      Err(Error::Unsupported)
   }

   /// Opens a URL or local path with the system handler. Callers have
   /// already checked the URL scheme.
   fn open(_target: &str) -> Result<(), Error> {
      Err(Error::Unsupported)
   }

   /// Asks for one file matching `pick` with the native picker.
   fn pick_path(_pick: &Pick) -> Option<PathBuf> {
      None
   }

   fn notify(_title: &str, _body: &str) {}

   fn notify_caps() -> NotifyCaps {
      NotifyCaps::default()
   }

   /// Shows `ask`, false when it couldn't.
   fn ask(_ask: &Ask<'_>) -> bool {
      false
   }

   /// Shows or updates `progress`, false when it couldn't.
   fn progress(_progress: &Progress<'_>) -> bool {
      false
   }

   /// Starts the tray and hotkeys after [`config`] is set.
   fn start_tray() {}

   /// Shows a native warning box and waits until it is dismissed.
   fn alert(_title: &str, _body: &str) {}

   /// Asks a native yes or no question and waits for it, true for yes.
   fn confirm(_title: &str, _body: &str) -> bool {
      false
   }

   /// The installed Sunbird launcher that starts Discord with the loader:
   /// `sunbird.exe`, the Linux `sunbird` script, or `Sunbird.app`.
   fn launcher() -> Option<PathBuf> {
      None
   }

   /// Starts [`Self::launcher`] when the user logs in, or stops doing so.
   fn set_autostart(_mode: Autostart) -> Result<(), Error> {
      Err(Error::Unsupported)
   }

   /// Makes `discord://` links start Discord through [`Self::launcher`].
   fn claim_links() -> Result<(), Error> {
      Err(Error::Unsupported)
   }

   /// Makes Discord's own start-at-login entry start it through
   /// [`Self::launcher`].
   fn claim_startup() -> Result<(), Error> {
      Err(Error::Unsupported)
   }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
struct Os;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
impl DesktopHost for Os {}

static CONFIG: OnceLock<TrayConfig> = OnceLock::new();

fn config() -> Option<&'static TrayConfig> {
   CONFIG.get()
}

/// Starts the desktop system tray icon, which opens `DevTools`.
pub fn start_tray(config: TrayConfig) {
   let _ = CONFIG.set(config);
   Os::start_tray();
}

/// The `DevTools` shortcut as Sunbird's pages name it: Command on macOS, where
/// Control-Shift-X would be out of place, Control elsewhere.
pub const DEVTOOLS_SHORTCUT: &str = if cfg!(target_os = "macos") {
   "Cmd+Shift+X"
} else {
   "Ctrl+Shift+X"
};

/// A letter or digit pressed with Control or Alt while Discord's main window
/// is focused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
   /// `A`-`Z` or `0`-`9`.
   pub key:   u8,
   pub ctrl:  bool,
   pub shift: bool,
   pub alt:   bool,
}

static SHORTCUT_HANDLER: OnceLock<fn(Shortcut) -> bool> = OnceLock::new();

/// Sends [`Shortcut`]s to `handler`, which returns whether it took the key so
/// Discord never sees it. It runs on Discord's UI thread, so it must not wait.
/// Only the first handler set counts.
pub fn set_shortcut_handler(handler: fn(Shortcut) -> bool) {
   let _ = SHORTCUT_HANDLER.set(handler);
}

#[cfg(any(windows, target_os = "macos"))]
fn take_shortcut(shortcut: Shortcut) -> bool {
   SHORTCUT_HANDLER
      .get()
      .is_some_and(|handler| handler(shortcut))
}

static TAKE_F1: AtomicBool = AtomicBool::new(false);

/// Has the platform key hooks drop F1 before Discord sees it while `on`.
pub fn take_f1(on: bool) {
   TAKE_F1.store(on, Ordering::Relaxed);
}

#[must_use]
pub fn f1_taken() -> bool {
   TAKE_F1.load(Ordering::Relaxed)
}

/// Opens the Sunbird `DevTools` / Runtime Console in the default browser
/// ([`DEVTOOLS_SHORTCUT`] while Discord Phoenix is focused).
pub fn open_devtools() {
   if let Some(config) = config() {
      open_page(&(config.devtools_url)());
   }
}

fn open_page(url: &str) {
   if let Err(err) = open_url(url) {
      log::warn!("desktop ui: could not open {url}: {err}");
   }
}

/// Copies `text` to the system clipboard.
pub fn copy(text: &str) -> Result<(), Error> {
   Os::copy(text)
}

/// What a native file picker asks for.
pub struct Pick {
   pub title:      &'static str,
   /// The filter's name, shown beside its patterns.
   pub label:      &'static str,
   /// Extensions without their dot, the first being the default.
   pub extensions: &'static [&'static str],
}

impl Pick {
   pub const PLUGIN: Self = Self {
      title:      "Install Kittycord Plugin (.js, .wasm)",
      label:      "Kittycord Plugins",
      extensions: &["js", "wasm"],
   };
   pub const THEME: Self = Self {
      title:      "Import Kittycord Theme (.css, .json)",
      label:      "Themes",
      extensions: &["css", "json"],
   };
   /// Any file, for a plugin command that takes one.
   pub const ANY: Self = Self {
      title:      "Choose a File for the Command",
      label:      "All Files",
      extensions: &[],
   };

   /// `*.js`-style patterns for the extensions.
   #[cfg_attr(
      not(any(target_os = "linux", windows)),
      expect(
         dead_code,
         reason = "only the Linux and Windows pickers take glob patterns"
      )
   )]
   fn patterns(&self) -> Vec<String> {
      if self.extensions.is_empty() {
         return vec!["*".to_owned()];
      }
      self.extensions.iter().map(|ext| format!("*.{ext}")).collect()
   }
}

/// Opens the native OS file picker for one file matching `pick`.
#[must_use]
pub fn pick_path(pick: &Pick) -> Option<PathBuf> {
   Os::pick_path(pick)
}

/// Opens the native OS file picker for choosing a `.js` or `.wasm` plugin to
/// install (`(file_name, bytes)`).
#[must_use]
pub fn pick_plugin_file() -> Option<(String, Vec<u8>)> {
   let path = Os::pick_path(&Pick::PLUGIN)?;
   let name = path.file_name()?.to_string_lossy().into_owned();
   let bytes = std::fs::read(&path).ok()?;
   Some((name, bytes))
}

/// Opens `url` in the system's default browser / handler.
pub fn open_url(url: &str) -> Result<(), Error> {
   if !url.starts_with("https://") && !url.starts_with("http://") && !url.starts_with("discord://")
   {
      return Err(Error::Platform {
         message: format!("refusing to open non-web URL: {url}"),
      });
   }
   Os::open(url)
}

type InApp = Box<dyn Fn(&str, Option<&str>) -> bool + Send + Sync>;

static IN_APP: OnceLock<InApp> = OnceLock::new();

/// Sends [`toast`] and [`notify`] to `show`, which draws them inside Discord
/// and returns false when it cannot, leaving them to the OS.
pub fn show_in_app(show: impl Fn(&str, Option<&str>) -> bool + Send + Sync + 'static) {
   let _ = IN_APP.set(Box::new(show));
}

fn in_app(title: &str, body: Option<&str>) -> bool {
   IN_APP.get().is_some_and(|show| show(title, body))
}

/// Shows a native warning box titled `title` and blocks until it is
/// dismissed, so call it off Discord's UI thread.
pub fn alert(title: &str, body: &str) {
   log::warn!("[alert] {title}: {body}");
   Os::alert(title, body);
}

/// Asks a native yes or no question and blocks for the answer, true for yes
/// (false when the OS has no way to ask). Call it off Discord's UI thread.
#[must_use]
pub fn confirm(title: &str, body: &str) -> bool {
   Os::confirm(title, body)
}

/// The installed Sunbird launcher, when there is one.
#[must_use]
pub fn launcher() -> Option<PathBuf> {
   Os::launcher()
}

/// Adds or removes the OS entry that starts Sunbird's launcher at login.
pub fn set_autostart(mode: Autostart) -> Result<(), Error> {
   Os::set_autostart(mode)
}

/// Makes `discord://` links open Discord with Sunbird.
pub fn claim_links() -> Result<(), Error> {
   Os::claim_links()
}

/// Makes Discord's own "open on startup" switch start Discord with Sunbird.
pub fn claim_startup() -> Result<(), Error> {
   Os::claim_startup()
}

static NOTIFICATION_HANDLER: OnceLock<fn(&str, &str)> = OnceLock::new();

/// Sets what runs when a button of an [`ask`] or [`progress`] notification is
/// pressed, with its tag and the button's id, on a thread of its own.
pub fn set_notification_handler(handler: fn(&str, &str)) {
   let _ = NOTIFICATION_HANDLER.set(handler);
}

/// Hands a press to the handler off the thread the OS delivered it on.
#[cfg_attr(
   not(any(windows, target_os = "linux")),
   expect(dead_code, reason = "no backend with buttons on this target")
)]
fn pressed(tag: &str, button: &str) {
   log::info!("[notification] {tag}: {button}");
   if let Some(&handler) = NOTIFICATION_HANDLER.get() {
      let (tag, button) = (tag.to_owned(), button.to_owned());
      let _ = std::thread::Builder::new()
         .name("sunbird-notification".to_owned())
         .spawn(move || handler(&tag, &button));
   }
}

/// What this OS's notifications can show beyond a title and body.
#[must_use]
pub fn notify_caps() -> NotifyCaps {
   Os::notify_caps()
}

/// Shows a notification with buttons, false when the OS can't (see
/// [`notify_caps`]), and the caller falls back to its own page.
#[must_use]
pub fn ask(ask: &Ask<'_>) -> bool {
   log::info!("[ask] {}: {}", ask.title, ask.body);
   Os::notify_caps().actions && Os::ask(ask)
}

/// Shows or updates a progress notification, false when the OS can't.
#[must_use]
pub fn progress(progress: &Progress<'_>) -> bool {
   Os::notify_caps().progress && Os::progress(progress)
}

/// Shows a short desktop toast / notification message.
pub fn toast(message: &str) {
   log::info!("[toast] {message}");
   if !in_app(message, None) {
      Os::notify("Kittycord", message);
   }
}

/// Shows a titled desktop notification.
pub fn notify(title: &str, body: Option<&str>) {
   match body {
      Some(body) if !body.is_empty() => {
         log::info!("[notify] {title}: {body}");
         if !in_app(title, Some(body)) {
            Os::notify(title, body);
         }
      },
      _ => {
         log::info!("[notify] {title}");
         if !in_app(title, None) {
            Os::notify("Kittycord", title);
         }
      },
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn rejects_unsafe_url_schemes() {
      assert!(open_url("file:///C:/Windows/notepad.exe").is_err());
      assert!(open_url("javascript:alert(1)").is_err());
   }

   #[test]
   fn tray_menu_lists_every_action_once() {
      let actions = TrayAction::MENU.iter().flatten().collect::<Vec<_>>();
      assert_eq!(actions.len(), 6);
      for (at, action) in actions.iter().enumerate() {
         assert!(!actions[at + 1..].contains(action));
         assert_ne!(action.label(), "");
      }
   }

   #[test]
   fn dashboard_html_is_embedded() {
      assert!(DASHBOARD_HTML.contains("<title>Kittycord"));
      assert!(DASHBOARD_HTML.contains("/eval"));
      assert!(DASHBOARD_HTML.contains("/logs"));
   }
}
