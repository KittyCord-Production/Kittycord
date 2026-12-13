//! Linux desktop backend through the usual freedesktop command-line helpers,
//! so the crate links nothing beyond libc.

use std::{
   collections::HashMap,
   env,
   io::{
      BufRead as _,
      BufReader,
      Write as _,
   },
   path::PathBuf,
   process::{
      Child,
      Command,
      Stdio,
   },
   sync::{
      Arc,
      Mutex,
      MutexGuard,
      Once,
      OnceLock,
      PoisonError,
   },
   thread,
};

use crate::{
   Ask,
   Autostart,
   DesktopHost,
   Error,
   NotifyCaps,
   Pick,
   Progress,
   TrayAction,
};

/// The servers known to update a notification in place with the `value`
/// hint: dunst and swaync draw it as a bar, Plasma (6.7) shows only the
/// changing status text. GNOME Shell ignores the hint, and the rest are
/// unknown, so they get Sunbird's own bar instead.
const PROGRESS_SERVERS: [&str; 3] = ["Plasma", "dunst", "swaync"];

/// A shown notification: its id on the server, and the `notify-send` still
/// waiting for a press on it.
struct Shown {
   id:      u32,
   waiting: Option<Arc<Mutex<Option<Child>>>>,
}

static SHOWN: Mutex<Option<HashMap<String, Shown>>> = Mutex::new(None);

fn shown() -> MutexGuard<'static, Option<HashMap<String, Shown>>> {
   SHOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The server's id for `tag`'s notification, after stopping the `notify-send`
/// waiting on it, so a press on its replacement reaches only one of them.
fn replace(tag: &str) -> Option<u32> {
   let shown = shown().as_mut()?.remove(tag)?;
   if let Some(waiting) = shown.waiting
      && let Some(mut child) = waiting
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .take()
   {
      let _ = child.kill();
      let _ = child.wait();
   }
   Some(shown.id)
}

fn remember(tag: &str, id: u32, waiting: Option<Arc<Mutex<Option<Child>>>>) {
   shown()
      .get_or_insert_with(HashMap::new)
      .insert(tag.to_owned(), Shown { id, waiting });
}

/// `notify-send` 0.7.9 added `--print-id` and `--replace-id` and 0.7.10
/// `--action`; the server then decides: buttons when it lists `actions`, a
/// bar when it is one of [`PROGRESS_SERVERS`].
fn notify_caps() -> NotifyCaps {
   static CAPS: OnceLock<NotifyCaps> = OnceLock::new();
   *CAPS.get_or_init(|| {
      let output = |command: &mut Command| {
         command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
      };
      let help = output(Command::new("notify-send").arg("--help")).unwrap_or_default();
      if !["--action", "--print-id", "--replace-id"]
         .iter()
         .all(|flag| help.contains(flag))
      {
         log::info!("notifications: notify-send has no buttons or ids, Sunbird's pages show them");
         return NotifyCaps::default();
      }
      let call = |method: &str| {
         output(Command::new("gdbus").args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            &format!("org.freedesktop.Notifications.{method}"),
         ]))
         .unwrap_or_default()
      };
      // `(['body', 'actions', ...],)` and `('Plasma', 'KDE', '6.2.0', '1.2')`.
      let listed = call("GetCapabilities");
      let server = call("GetServerInformation");
      let name = server
         .trim_start_matches(['(', '\''])
         .split('\'')
         .next()
         .unwrap_or_default();
      let caps = NotifyCaps {
         actions:  listed.contains("'actions'"),
         progress: PROGRESS_SERVERS.contains(&name),
      };
      log::info!("notifications: {name:?} server, {caps:?}");
      caps
   })
}

/// `notify-send` with `flags`, in place of `tag`'s notification if it shows.
fn notify_send(tag: &str, flags: Vec<String>, title: &str, body: &str) -> Command {
   let mut send = Command::new("notify-send");
   send.args(["--app-name=Kittycord", "--print-id"]).args(flags);
   if let Some(id) = replace(tag) {
      send.arg(format!("--replace-id={id}"));
   }
   send.args(["--", title, body]);
   send
}

/// Shows `ask` and reads the pressed button's id from `notify-send`, which
/// waits for it. The id comes first.
fn ask(ask: &Ask<'_>) -> bool {
   let mut flags = vec!["--expire-time=0".to_owned()];
   flags.extend(
      ask.buttons
         .iter()
         .map(|(id, label)| format!("--action={id}={label}")),
   );
   let Ok(mut child) = notify_send(ask.tag, flags, ask.title, ask.body)
      .stdin(Stdio::null())
      .stdout(Stdio::piped())
      .stderr(Stdio::null())
      .spawn()
   else {
      return false;
   };
   let Some(stdout) = child.stdout.take() else {
      let _ = child.kill();
      let _ = child.wait();
      return false;
   };
   let waiting = Arc::new(Mutex::new(Some(child)));
   let tag = ask.tag.to_owned();
   let held = Arc::clone(&waiting);
   thread::Builder::new()
      .name("sunbird-ask".to_owned())
      .spawn(move || {
         let mut lines = BufReader::new(stdout).lines().map_while(Result::ok);
         if let Some(id) = lines.next().and_then(|line| line.trim().parse().ok()) {
            remember(&tag, id, Some(Arc::clone(&held)));
         }
         for line in lines {
            let button = line.trim();
            if !button.is_empty() {
               crate::pressed(&tag, button);
            }
         }
         let child = held.lock().unwrap_or_else(PoisonError::into_inner).take();
         if let Some(mut child) = child {
            let _ = child.wait();
         }
      })
      .is_ok()
}

/// Shows or updates `progress` with the `value` hint. Transient, so the
/// server's history keeps none of its steps.
fn progress(progress: &Progress<'_>) -> bool {
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "a percentage, clamped to 0..=100"
   )]
   let percent = (progress.fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
   let flags = vec![
      format!("--hint=int:value:{percent}"),
      "--hint=boolean:transient:true".to_owned(),
   ];
   let Ok(output) = notify_send(progress.tag, flags, progress.title, progress.status)
      .stdin(Stdio::null())
      .stderr(Stdio::null())
      .output()
   else {
      return false;
   };
   let id = String::from_utf8_lossy(&output.stdout).trim().parse().ok();
   if let Some(id) = id {
      remember(progress.tag, id, None);
   }
   output.status.success() && id.is_some()
}

/// The tray icon as an `AppIndicator` (`StatusNotifierItem`, which KDE shows
/// natively and GNOME with its `AppIndicator` extension), run by the system
/// Python's GTK bindings so Discord's process loads no GTK. Takes the icon,
/// then one label per [`TrayAction::MENU`] entry, empty for a separator.
/// Prints the index of each clicked entry and exits when its stdin closes,
/// which is when Discord exits.
const TRAY_PY: &str = r#"
import sys, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, GLib
try:
    gi.require_version("AyatanaAppIndicator3", "0.1")
    from gi.repository import AyatanaAppIndicator3 as AI
except (ValueError, ImportError):
    gi.require_version("AppIndicator3", "0.1")
    from gi.repository import AppIndicator3 as AI
tray = AI.Indicator.new("sunbird", sys.argv[1], AI.IndicatorCategory.APPLICATION_STATUS)
tray.set_title("Kittycord")
menu = Gtk.Menu()
for at, label in enumerate(sys.argv[2:]):
    item = Gtk.MenuItem(label=label) if label else Gtk.SeparatorMenuItem()
    if label:
        item.connect("activate", lambda _, at=at: print(at, flush=True))
    menu.append(item)
menu.show_all()
tray.set_menu(menu)
tray.set_status(AI.IndicatorStatus.ACTIVE)
GLib.io_add_watch(0, GLib.IO_IN | GLib.IO_HUP | GLib.IO_ERR, lambda *_: Gtk.main_quit())
Gtk.main()
"#;

fn pipe_to(mut command: Command, text: &str) -> bool {
   let Ok(mut child) = command
      .stdin(Stdio::piped())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .spawn()
   else {
      return false;
   };
   let written = child
      .stdin
      .take()
      .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
   child.wait().is_ok_and(|status| status.success()) && written
}

/// Spawns `command` and waits for it on a background thread, so it never
/// lingers as a zombie on Unix.
fn spawn_reaped(command: &mut Command) -> Result<(), Error> {
   let mut child = command.spawn().map_err(|err| {
      Error::Platform {
         message: format!("{}: {err}", command.get_program().display()),
      }
   })?;
   let _ = thread::Builder::new()
      .name("sunbird-reap".to_owned())
      .spawn(move || child.wait());
   Ok(())
}

/// Runs a dialog to its end, `None` when the tool isn't installed.
fn dialog(program: &str, args: &[&str]) -> Option<bool> {
   Command::new(program)
      .args(args)
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .status()
      .ok()
      .map(|status| status.success())
}

/// `$XDG_DATA_HOME`, or `~/.local/share`.
fn data_home() -> Option<PathBuf> {
   env::var_os("XDG_DATA_HOME")
      .filter(|dir| !dir.is_empty())
      .map(PathBuf::from)
      .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}

/// `$XDG_CONFIG_HOME/autostart/sunbird.desktop`, or under `~/.config`.
fn autostart_entry() -> Option<PathBuf> {
   env::var_os("XDG_CONFIG_HOME")
      .filter(|dir| !dir.is_empty())
      .map(PathBuf::from)
      .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
      .map(|config| config.join("autostart/sunbird.desktop"))
}

const fn platform(message: String) -> Error {
   Error::Platform { message }
}

pub struct Host;

impl DesktopHost for Host {
   fn alert(title: &str, body: &str) {
      let shown = dialog("zenity", &[
         "--warning",
         "--no-markup",
         "--title",
         title,
         "--text",
         body,
      ])
      .or_else(|| dialog("kdialog", &["--title", title, "--sorry", body]));
      if shown.is_none() {
         let _ = dialog("notify-send", &[
            "--app-name=Kittycord",
            "--urgency=critical",
            "--",
            title,
            body,
         ]);
      }
   }

   fn confirm(title: &str, body: &str) -> bool {
      dialog("zenity", &[
         "--question",
         "--no-markup",
         "--title",
         title,
         "--text",
         body,
      ])
      .or_else(|| dialog("kdialog", &["--title", title, "--yesno", body]))
      .unwrap_or(false)
   }

   /// `SUNBIRD` names a launcher a distribution package installed.
   fn launcher() -> Option<PathBuf> {
      env::var_os("SUNBIRD")
         .map(PathBuf::from)
         .into_iter()
         .chain(data_home().map(|home| home.join("sunbird/sunbird")))
         .find(|launcher| launcher.is_file())
   }

   fn set_autostart(mode: Autostart) -> Result<(), Error> {
      let entry = autostart_entry().ok_or_else(|| platform("HOME is unset".to_owned()))?;
      if mode == Autostart::Disabled {
         return match std::fs::remove_file(&entry) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
               Err(platform(format!("{}: {err}", entry.display())))
            },
            _ => Ok(()),
         };
      }
      let launcher = Self::launcher()
         .ok_or_else(|| platform("the Kittycord launcher is not installed".to_owned()))?;
      // `sunbird-linux.sh` refuses homes with spaces or quotes, so the path
      // needs no escaping inside the quotes.
      let text = format!(
         "[Desktop Entry]\nType=Application\nName=Kittycord\nComment=Discord with \
          Kittycord\nExec=\"{}\"\nIcon=discord\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
         launcher.display()
      );
      if let Some(dir) = entry.parent() {
         std::fs::create_dir_all(dir)
            .map_err(|err| platform(format!("{}: {err}", dir.display())))?;
      }
      std::fs::write(&entry, text).map_err(|err| platform(format!("{}: {err}", entry.display())))
   }

   fn copy(text: &str) -> Result<(), Error> {
      let wayland = env::var_os("WAYLAND_DISPLAY").is_some();
      let mut tools = Vec::with_capacity(3);
      if wayland {
         tools.push(Command::new("wl-copy"));
      }
      let mut xclip = Command::new("xclip");
      xclip.args(["-selection", "clipboard"]);
      let mut xsel = Command::new("xsel");
      xsel.args(["--clipboard", "--input"]);
      tools.extend([xclip, xsel]);
      if tools.into_iter().any(|tool| pipe_to(tool, text)) {
         return Ok(());
      }
      Err(Error::Platform {
         message: "no clipboard tool worked (wl-copy, xclip, xsel)".to_owned(),
      })
   }

   fn open(target: &str) -> Result<(), Error> {
      spawn_reaped(Command::new("xdg-open").arg(target))
   }

   fn pick_path(pick: &Pick) -> Option<PathBuf> {
      let patterns = pick.patterns().join(" ");
      let mut zenity = Command::new("zenity");
      zenity.args([
         "--file-selection".to_owned(),
         format!("--title={}", pick.title),
      ]);
      if !pick.extensions.is_empty() {
         zenity.arg(format!("--file-filter={} | {patterns}", pick.label));
      }
      zenity.arg("--file-filter=All Files | *");
      let mut kdialog = Command::new("kdialog");
      kdialog.args([
         "--title",
         pick.title,
         "--getopenfilename",
         ".",
         &format!("{patterns}|{}", pick.label),
      ]);
      // The first dialog that starts decides; a cancel there is final.
      let output = [zenity, kdialog]
         .into_iter()
         .find_map(|mut dialog| dialog.stderr(Stdio::null()).output().ok())?;
      let path = String::from_utf8(output.stdout).ok()?;
      let path = path.trim_end_matches('\n');
      (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
   }

   fn notify(title: &str, body: &str) {
      let mut send = Command::new("notify-send");
      send.args(["--app-name=Kittycord", "--", title, body]);
      if let Err(err) = spawn_reaped(&mut send) {
         log::debug!("notify: {err}");
      }
   }

   fn notify_caps() -> NotifyCaps {
      notify_caps()
   }

   fn ask(ask: &Ask<'_>) -> bool {
      self::ask(ask)
   }

   fn progress(progress: &Progress<'_>) -> bool {
      self::progress(progress)
   }

   fn start_tray() {
      static STARTED: Once = Once::new();
      STARTED.call_once(|| {
         if let Err(err) = start_indicator() {
            log::info!("tray: {err}, press Ctrl+Shift+X in Discord for Sunbird DevTools");
         }
      });
   }
}

/// Sunbird's tray icon, written beside the launcher in
/// `$XDG_DATA_HOME/sunbird`. Its file name is what the tray host looks up:
/// Plasma draws Discord's app icon for anything named `com.discord.libdiscord`,
/// whatever the file holds.
const TRAY_ICON: &[u8] = include_bytes!("tools.sunbird.Sunbird.png");

/// Sunbird's own icon, else Discord's from its `AppImage` or package, else
/// Discord's icon name.
fn icon() -> String {
   if let Some(dir) = data_home().map(|data| data.join("sunbird")) {
      let png = dir.join("tools.sunbird.Sunbird.png");
      let current = std::fs::read(&png).is_ok_and(|bytes| bytes == TRAY_ICON);
      let written = if current {
         Ok(())
      } else {
         std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&png, TRAY_ICON))
      };
      match written {
         Ok(()) => return png.to_string_lossy().into_owned(),
         Err(err) => {
            log::warn!(
               "tray: writing {}: {err}, using Discord's icon",
               png.display()
            );
         },
      }
   }
   env::current_exe()
      .ok()
      .and_then(|exe| {
         Some(
            exe.parent()?
               .parent()?
               .join("share/icons/hicolor/64x64/apps"),
         )
      })
      .map(|dir| dir.join("com.discord.libdiscord.png"))
      .filter(|png| png.is_file())
      .map_or_else(
         || "com.discord.libdiscord".to_owned(),
         |png| png.to_string_lossy().into_owned(),
      )
}

fn start_indicator() -> Result<(), Error> {
   let mut python = Command::new("python3");
   python
      .args(["-I", "-c", TRAY_PY])
      .arg(icon())
      .args(TrayAction::MENU.map(|entry| entry.map_or("", TrayAction::label)))
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::null());
   let mut child = python.spawn().map_err(|err| {
      Error::Platform {
         message: format!("python3 for the tray: {err}"),
      }
   })?;
   let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
      return Err(Error::Platform {
         message: "tray pipes missing".to_owned(),
      });
   };
   thread::Builder::new()
      .name("sunbird-tray".to_owned())
      .spawn(move || {
         for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(action) = line
               .trim()
               .parse::<usize>()
               .ok()
               .and_then(|at| TrayAction::MENU.get(at).copied().flatten())
            {
               action.run();
            }
         }
         drop(stdin);
         if child.wait().is_ok_and(|status| !status.success()) {
            log::info!(
               "tray: needs python3 with GTK 3 and AppIndicator bindings; press Ctrl+Shift+X in \
                Discord for Kittycord DevTools"
            );
         }
      })
      .map(drop)
      .map_err(|err| {
         Error::Platform {
            message: format!("tray thread: {err}"),
         }
      })
}
