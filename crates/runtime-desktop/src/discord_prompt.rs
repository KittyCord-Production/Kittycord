//! Brings the pinned Discord build (`discord_update`) in. With updates on it
//! downloads by itself, since the launcher keeps the loader it has until that
//! build is staged, and the restart installs both. With updates off a Discord
//! dialog offers it once per pinned build: Later leaves it to the Updater
//! tab's row, and only a newer pin asks again. Either download shows its bar
//! in that row, and a dialog asks for the restart once the build is ready.

use std::{
   sync::atomic::{
      AtomicBool,
      Ordering,
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use crate::{
   discord_pins::{
      SUNBIRD,
      once_per_pin,
   },
   discord_update::{
      self,
      Distro,
      State,
      mb,
   },
   modal::{
      self,
      ChoiceOption,
      ModalSection,
   },
   notices::{
      self,
      Notice,
   },
};

/// In Sunbird's home, the last pinned build the user was offered. The OS
/// notification that asked before kept `discord-update.prompted`, and could
/// go unseen, so the dialog keeps its own record.
const PROMPTED: &str = "discord-update.asked";
const WHERE: &str = "User Settings -> Kittycord -> Updater";
/// How long a start's dialog waits for Discord's window to draw.
const WINDOW_WAIT: Duration = Duration::from_secs(60);
/// How long a dialog stays open unanswered before it counts as closed.
const ANSWER_WAIT: Duration = Duration::from_hours(24);

/// Set while a download a dialog started runs, so its outcome shows in a
/// dialog too.
static FOLLOWING: AtomicBool = AtomicBool::new(false);

/// What became of a dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
   /// The button at this index was pressed.
   Pressed(usize),
   /// It was closed without a press.
   Closed,
   /// Discord drew no dialog in time.
   NotShown,
}

/// Waits up to [`WINDOW_WAIT`] for Discord's window to draw dialogs.
fn window_ready() -> bool {
   let until = Instant::now() + WINDOW_WAIT;
   while !(modal::hooked() && modal::window_seen()) {
      if Instant::now() >= until {
         return false;
      }
      thread::sleep(Duration::from_millis(250));
   }
   true
}

/// Asks in a Discord dialog once Discord's window draws. Blocks, so it runs
/// off Discord's threads.
pub fn ask(title: &str, body: &str, buttons: &[&str]) -> Answer {
   if !window_ready() {
      return Answer::NotShown;
   }
   let choice = modal::open_choice(
      title.to_owned(),
      Some(ModalSection::Text {
         title: None,
         text:  body.to_owned(),
      }),
      buttons
         .iter()
         .map(|label| {
            ChoiceOption {
               label:  (*label).to_owned(),
               danger: false,
            }
         })
         .collect(),
   );
   let Some(index) = choice.wait(ANSWER_WAIT) else {
      modal::dismiss_choice(&choice);
      return Answer::Closed;
   };
   usize::try_from(index).map_or(Answer::Closed, Answer::Pressed)
}

/// Shows the outcome of the download about to start in dialogs, for one
/// started from a dialog or a banner.
pub fn follow() {
   FOLLOWING.store(true, Ordering::Relaxed);
}

/// Downloads `distro` for the Sunbird update waiting on it, and asks for the
/// restart once it is ready. A start that finds it still missing downloads it
/// again.
pub fn fetch(distro: Distro) {
   log::info!(
      "discord update: downloading Discord {} for Kittycord",
      distro.version
   );
   follow();
   if !discord_update::download_distro(distro) {
      FOLLOWING.store(false, Ordering::Relaxed);
   }
}

/// Offers `distro` unless it or a newer build was offered before. Blocks
/// until it is answered.
pub fn offer(distro: &Distro) {
   let title = format!("Discord update for Kittycord {SUNBIRD}");
   let body = format!(
      "Discord {} is ready to download ({:.0} MB). Kittycord is tested with this build, and the \
       next restart installs it.",
      distro.version,
      mb(distro.size)
   );
   // Recorded only once a dialog can draw, so a start that shows none asks
   // again next time.
   if !window_ready() || !once_per_pin(PROMPTED, &distro.version) {
      return;
   }
   match ask(&title, &body, &["Download", "Later"]) {
      Answer::Pressed(0) => {
         follow();
         discord_update::download();
         banner(
            &format!("Downloading Discord {}", distro.version),
            &format!("Its progress shows in {WHERE}."),
         );
      },
      Answer::NotShown => banner(&title, &format!("{body} Download it from {WHERE}.")),
      Answer::Pressed(_) | Answer::Closed => {},
   }
}

/// Follows a download a dialog started, as `discord_update` moves it along.
pub fn changed(state: &State) {
   if !FOLLOWING.load(Ordering::Relaxed) {
      return;
   }
   match state {
      State::Ready(label) => {
         FOLLOWING.store(false, Ordering::Relaxed);
         let title = format!("{label} is ready");
         // Asking blocks, and this runs on the download's thread.
         thread::spawn(move || {
            let body =
               if phoenix_runtime::update::found().is_some_and(|found| found.loader.is_some()) {
                  "Restart Discord to install it with the Kittycord update. Later installs both the \
                   next time Discord starts."
               } else {
                  "Restart Discord to install it. Later installs it the next time Discord starts."
               };
            match ask(&title, body, &["Restart", "Later"]) {
               Answer::Pressed(0) => discord_update::restart(),
               Answer::NotShown => {
                  banner(&title, &format!("Restart Discord from {WHERE} to install it."));
               },
               Answer::Pressed(_) | Answer::Closed => {},
            }
         });
      },
      State::Failed(err) => {
         FOLLOWING.store(false, Ordering::Relaxed);
         banner("Discord update failed", err);
      },
      // Canceled from the Updater row, which offers it again.
      State::Available(_) => FOLLOWING.store(false, Ordering::Relaxed),
      _ => {},
   }
}

/// A banner inside Discord that stays until closed, or the OS's plain
/// notification before banners can draw.
fn banner(title: &str, body: &str) {
   let notice = Notice {
      duration: None,
      ..Notice::plain("Kittycord", title, Some(body))
   };
   if notices::show(notice).is_none() {
      phoenix_ui_desktop::notify(title, Some(body));
   }
}
