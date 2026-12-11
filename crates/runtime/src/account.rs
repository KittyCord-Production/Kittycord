//! The account in front, and the `switched` signal plugins get when another
//! one comes to the front.
//!
//! Desktop keeps every signed-in account's client connected, and a switch
//! only changes which one is shown, so no READY marks it. The platform names
//! the front account from data it already holds
//! ([`Platform::front_account`]), never by calling into Discord, since the
//! paths that ask can run on Discord's own threads while it holds its store's
//! write lock. Those paths ask again through [`nudge`] and [`nudge_now`], and
//! a new account counts as a switch only once it stayed in front for
//! [`SETTLE`].

use std::{
   collections::VecDeque,
   sync::{
      LazyLock,
      Mutex,
      MutexGuard,
      PoisonError,
      atomic::{
         AtomicU64,
         Ordering,
      },
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use crate::Platform;

/// Who the platform says is in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontAccount {
   User(u64),
   /// No account's client has come up yet.
   NotReady,
   /// The platform shows one account at a time, or can't tell which one is
   /// in front: the store's signed-in user stands in and no switch is told.
   Untracked,
}

/// The least time between two checks that [`nudge`] starts. The request path
/// nudges on every request Discord sends.
const GAP: Duration = Duration::from_secs(1);
/// How long a new account must stay in front, read again after this long,
/// before it counts as a switch. A reading that falls back to the account
/// before, or to no account, in between was never one.
const SETTLE: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
struct State {
   front:     Option<u64>,
   /// An account read in front that isn't `front` yet, with when it was first
   /// read in milliseconds after [`ORIGIN`].
   candidate: Option<(u64, u64)>,
   /// Switches not yet told to plugins, oldest first.
   switched:  VecDeque<u64>,
   /// A check of the platform's front account is due.
   check:     bool,
   /// A pool thread is working through `check` and `switched`.
   running:   bool,
}

impl State {
   const fn new() -> Self {
      Self {
         front:     None,
         candidate: None,
         switched:  VecDeque::new(),
         check:     false,
         running:   false,
      }
   }

   /// Takes one reading of who is in front at `now`, queueing a switch once a
   /// new account held for [`SETTLE`]. The first account read is where
   /// plugins started, not a switch. Returns whether a new account waits to
   /// settle, so the caller reads again.
   fn read(&mut self, reading: FrontAccount, now: u64) -> bool {
      let FrontAccount::User(user) = reading else {
         // Not knowing who is in front says nothing about a switch, and
         // breaks a new account's run.
         self.candidate = None;
         return false;
      };
      match self.front {
         None => {
            self.front = Some(user);
            self.candidate = None;
            false
         },
         Some(front) if front == user => {
            self.candidate = None;
            false
         },
         Some(_) => {
            match self.candidate {
               Some((seen, since)) if seen == user => {
                  if now.saturating_sub(since) < millis(SETTLE) {
                     return true;
                  }
                  self.front = Some(user);
                  self.candidate = None;
                  self.switched.push_back(user);
                  false
               },
               _ => {
                  self.candidate = Some((user, now));
                  true
               },
            }
         },
      }
   }

   /// The worker's next job, or `None` once it stops.
   fn next(&mut self) -> Option<Job> {
      if std::mem::take(&mut self.check) {
         Some(Job::Check)
      } else if let Some(user) = self.switched.pop_front() {
         Some(Job::Tell(user))
      } else {
         self.running = false;
         None
      }
   }
}

static STATE: Mutex<State> = Mutex::new(State::new());
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
/// Milliseconds after [`ORIGIN`] of the last check [`nudge`] started, plus
/// one so 0 means never.
static LAST_NUDGE: AtomicU64 = AtomicU64::new(0);

fn state() -> MutexGuard<'static, State> {
   STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(duration: Duration) -> u64 {
   u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Milliseconds after [`ORIGIN`], plus one so 0 means never.
fn now() -> u64 {
   millis(ORIGIN.elapsed()).saturating_add(1)
}

fn front_account() -> FrontAccount {
   crate::platform().map_or(FrontAccount::NotReady, Platform::front_account)
}

/// The signed-in user plugins see: the account in front where the platform
/// names it, else the user of the store Phoenix shows. It reads only what
/// Sunbird holds, so plugins may ask from any hook.
#[must_use]
pub fn current_user() -> Option<u64> {
   let reading = front_account();
   if let FrontAccount::User(user) = reading {
      // The account a plugin starts from is where the next switch is told
      // from.
      wake(|state| {
         if state.read(reading, now()) {
            state.check = true;
         }
      });
      return Some(user);
   }
   crate::store::current_user(&crate::state()?.files_dir())
}

/// Asks the platform who is in front again, at most once per [`GAP`], for
/// paths that run often.
pub fn nudge() {
   let now = now();
   let last = LAST_NUDGE.load(Ordering::Relaxed);
   if !due(last, now) {
      return;
   }
   if LAST_NUDGE
      .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
      .is_ok()
   {
      nudge_now();
   }
}

/// Asks the platform who is in front again, for paths that run when the
/// account on screen may just have changed.
pub fn nudge_now() {
   wake(|state| state.check = true);
}

fn due(last: u64, now: u64) -> bool {
   last == 0 || now.saturating_sub(last) >= millis(GAP)
}

/// Applies `change` and starts the worker unless one runs, which picks the
/// change up before it stops. One worker keeps switches in order.
fn wake(change: impl FnOnce(&mut State)) {
   let start = {
      let mut state = state();
      change(&mut state);
      let pending = state.check || !state.switched.is_empty();
      pending && !std::mem::replace(&mut state.running, true)
   };
   if start {
      let running = Running { armed: true };
      crate::wasm::session::detach(move || work(running));
   }
}

/// Clears `running` when the pool drops the worker unrun, so the next change
/// starts another.
struct Running {
   armed: bool,
}

impl Drop for Running {
   fn drop(&mut self) {
      if self.armed {
         state().running = false;
      }
   }
}

#[derive(Debug, PartialEq, Eq)]
enum Job {
   Check,
   Tell(u64),
}

fn work(mut running: Running) {
   loop {
      let Some(job) = state().next() else {
         running.armed = false;
         return;
      };
      match job {
         Job::Check => {
            let settling = state().read(front_account(), now());
            if settling {
               // Read again once a new account had time to settle; the
               // worker stays up meanwhile so switches keep their order.
               thread::sleep(SETTLE);
               state().check = true;
            }
         },
         Job::Tell(user) => tell(user),
      }
   }
}

fn tell(user: u64) {
   log::info!("account: another signed-in account came to the front");
   if let Some(host) = crate::wasm::host() {
      host.account_switched(user);
   }
   if let Some(engine) = crate::engine() {
      engine.account_switched(user);
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   const SETTLED: u64 = 1000;

   fn user(id: u64) -> FrontAccount {
      FrontAccount::User(id)
   }

   /// Feeds `readings` at their times and returns the switches told.
   fn run(readings: &[(FrontAccount, u64)]) -> Vec<u64> {
      let mut state = State::new();
      for &(reading, at) in readings {
         state.read(reading, at);
      }
      state.switched.drain(..).collect()
   }

   #[test]
   fn the_first_account_is_no_switch() {
      assert_eq!(run(&[(user(1), 1)]), Vec::<u64>::new());
      // Startup reads nothing at first, then the account plugins start from.
      let startup = [
         (FrontAccount::NotReady, 1),
         (FrontAccount::Untracked, 2),
         (user(1), 3),
         (user(1), 3 + SETTLED),
      ];
      assert_eq!(run(&startup), Vec::<u64>::new());
   }

   #[test]
   fn a_new_account_counts_once_it_stayed_in_front() {
      assert_eq!(
         run(&[(user(1), 1), (user(2), 10), (user(2), 500)]),
         Vec::<u64>::new()
      );
      let held = [
         (user(1), 1),
         (user(2), 10),
         (user(2), 500),
         (user(2), 10 + SETTLED),
         (user(2), 20 + SETTLED),
         (user(2), 30 + 5 * SETTLED),
      ];
      assert_eq!(run(&held), [2]);
   }

   #[test]
   fn sources_that_disagree_never_switch() {
      // Two sources answering in turn, however long it goes on.
      let flapping = (0..20)
         .map(|step| (user(1 + step % 2), 1 + step * SETTLED))
         .collect::<Vec<_>>();
      assert_eq!(run(&flapping), Vec::<u64>::new());
   }

   #[test]
   fn not_knowing_in_between_breaks_the_run() {
      for unknown in [FrontAccount::NotReady, FrontAccount::Untracked] {
         let broken = [
            (user(1), 1),
            (user(2), 10),
            (unknown, 20),
            (user(2), 10 + SETTLED),
         ];
         assert_eq!(run(&broken), Vec::<u64>::new());
         let resumed = [
            (user(1), 1),
            (user(2), 10),
            (unknown, 20),
            (user(2), 10 + SETTLED),
            (user(2), 10 + 2 * SETTLED),
         ];
         assert_eq!(run(&resumed), [2]);
      }
      // Unknown alone, with an account in front, is no switch either.
      let gaps = [
         (user(1), 1),
         (FrontAccount::NotReady, 10),
         (user(1), 20 + SETTLED),
      ];
      assert_eq!(run(&gaps), Vec::<u64>::new());
   }

   #[test]
   fn switching_back_and_forth_tells_each_settled_one_in_order() {
      let switches = [
         (user(1), 1),
         (user(2), 10),
         (user(2), 10 + SETTLED),
         (user(1), 20 + SETTLED),
         (user(1), 20 + 2 * SETTLED),
         (user(3), 30 + 2 * SETTLED),
         (user(3), 30 + 3 * SETTLED),
      ];
      assert_eq!(run(&switches), [2, 1, 3]);
   }

   #[test]
   fn reading_returns_whether_to_read_again() {
      let mut state = State::new();
      assert!(!state.read(user(1), 1));
      assert!(state.read(user(2), 10));
      assert!(state.read(user(2), 20));
      assert!(!state.read(user(2), 10 + SETTLED));
      assert!(!state.read(user(2), 20 + SETTLED));
   }

   #[test]
   fn the_worker_checks_then_tells_each_switch_and_stops() {
      let mut state = State::new();
      state.read(user(1), 1);
      state.read(user(2), 10);
      state.read(user(2), 10 + SETTLED);
      state.running = true;
      state.check = true;
      assert_eq!(state.next(), Some(Job::Check));
      assert_eq!(state.next(), Some(Job::Tell(2)));
      assert_eq!(state.next(), None);
      assert!(!state.running);
   }

   #[test]
   fn nudges_wait_out_the_gap() {
      let gap = millis(GAP);
      assert!(due(0, 1));
      assert!(!due(1, gap));
      assert!(due(1, gap + 1));
   }
}
