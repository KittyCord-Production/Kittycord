//! libdiscord's named commands ([`phoenix_sigs::locate::commands`]): a
//! `{"type": name, ...args}` JSON request in, a JSON reply out, through the
//! client's own command runner.
//!
//! Only commands that finish on their first poll run: the rest await
//! Discord's async runtime, which is not ours to drive, so they come back as
//! [`Error::Pending`] instead.

use std::{
   ffi::c_void,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicUsize,
         Ordering,
      },
   },
   task::{
      Context,
      Waker,
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::commands;

/// `Pin<Box<dyn Future<Output = Vec<u8>>>>`.
#[repr(C)]
struct RawFuture {
   ptr:    *mut u8,
   vtable: *const FutureVtable,
}

#[repr(C)]
struct FutureVtable {
   drop:  Option<unsafe fn(*mut u8)>,
   size:  usize,
   align: usize,
   /// Rust ABI, `Poll<Vec<u8>>` through the return slot.
   poll:  unsafe fn(*mut u8, *mut Context<'_>) -> RawPoll,
}

/// `Poll<Vec<u8>>`: the reply's `{cap, ptr, len}`, `cap` all ones while
/// pending.
#[repr(C)]
struct RawPoll {
   cap: usize,
   ptr: *mut u8,
   len: usize,
}

const PENDING: usize = usize::MAX;

/// Rust ABI, the box and its vtable returned in two registers.
type RunnerFn = unsafe fn(*const AtomicUsize, *const u8, usize) -> RawFuture;
type GetFn = unsafe extern "C" fn(*mut u8, *const usize, u64) -> *mut u8;
/// `Client::new`'s future poll, Rust ABI.
type ClientPollFn = unsafe fn(*mut u8, *mut c_void) -> ClientPoll;

/// `Poll<Result<Client, E>>` in two registers: the variant, then the
/// client's `Arc` or the error.
#[repr(C)]
#[derive(Clone, Copy)]
struct ClientPoll {
   variant: usize,
   value:   usize,
}

const CLIENT_OK: usize = 0;

static RUNNER: OnceLock<RunnerFn> = OnceLock::new();
static ORIG_GET: OnceLock<GetFn> = OnceLock::new();
static ORIG_CLIENT_POLL: OnceLock<ClientPollFn> = OnceLock::new();
/// The chat bar's client once it has drawn.
static ON_SCREEN: AtomicUsize = AtomicUsize::new(0);
/// Every client seen, each holding one strong count. Every signed-in account
/// has its own.
static KEPT: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Desktop's main account and its client, matched by asking each.
static MAIN: Mutex<Option<(String, usize)>> = Mutex::new(None);
/// Each client's user, which never changes: a client is one account's login.
static USERS: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

#[derive(Debug)]
pub enum Error {
   /// The runner is not located, or no client has been seen yet.
   Unavailable,
   /// The command awaits Discord's runtime.
   Pending,
   /// The reply is not UTF-8.
   Reply,
}

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::COMMANDS.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("commands: {err}, plugins fall back to the UI");
         return;
      },
   };
   // SAFETY: the located runner, whose Rust-ABI signature `RunnerFn` spells.
   let _ = RUNNER.set(unsafe { std::mem::transmute::<usize, RunnerFn>(found.runner) });
   log::info!("commands: runner @ {:#x}", found.runner);
   match found.pending_get {
      // SAFETY: runs from `prepare` before Discord's threads, and
      // `get_detour` has the getter's signature with the return slot first.
      Some(getter) => {
         if let Some(orig) = unsafe {
            crate::hook_sret::<GetFn>(
               image,
               getter,
               get_detour as *const () as usize,
               "commands: pending reply hook failed",
            )
         } {
            let _ = ORIG_GET.set(orig);
         }
      },
      None => {
         log::warn!("commands: no pending reply getter, the newest account's client runs them");
      },
   }
   match crate::located::get("commands::client_new", || commands::client_new(ix)) {
      // SAFETY: runs from `prepare` before Discord builds a client, and
      // `client_poll_detour` has the poll's Rust-ABI signature.
      Ok(poll) => {
         if let Some(orig) = unsafe {
            crate::hook::<ClientPollFn>(
               image,
               poll,
               client_poll_detour as *const () as usize,
               "commands: Client::new hook failed",
            )
         } {
            let _ = ORIG_CLIENT_POLL.set(orig);
         }
      },
      Err(err) => log::warn!("commands: {err}, the client comes from the chat bar"),
   }
}

/// Keeps each client `Client::new` builds, so commands run from startup.
unsafe fn client_poll_detour(future: *mut u8, cx: *mut c_void) -> ClientPoll {
   let orig = *ORIG_CLIENT_POLL
      .get()
      .expect("the detour only runs once ORIG_CLIENT_POLL is set");
   // SAFETY: forwards the poll's arguments.
   let polled = unsafe { orig(future, cx) };
   if polled.variant == CLIENT_OK && polled.value != 0 {
      keep(polled.value);
      log::info!("commands: a client is ready");
   }
   polled
}

/// Keeps `arc` alive with one strong count, the first time it is seen.
fn keep(arc: usize) {
   let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
   if !kept.contains(&arc) {
      // ponytail: each client keeps one strong count for the app's life, one
      // per account login, so it never adds up.
      // SAFETY: `arc` is a live client `Arc`, whose strong count is its first
      // word.
      unsafe { (*(arc as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed) };
      kept.push(arc);
   }
}

/// The client of the account in front: the one signed in as Desktop's main
/// account, which follows account switches before any chat bar draws, else
/// the chat bar's once it has drawn, else the newest.
fn client() -> Option<usize> {
   let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner).clone();
   let on_screen = ON_SCREEN.load(Ordering::Acquire);
   main_client(&kept)
      .or_else(|| (on_screen != 0).then_some(on_screen))
      .or_else(|| kept.last().copied())
}

/// Whose session a plugin's Discord request goes out with.
#[derive(Debug, PartialEq, Eq)]
pub enum Front {
   /// The user id of the account in front.
   User(String),
   /// No client has come up yet, so no account is in front.
   NotReady,
   /// The accounts can't be told apart, for this reason.
   Unknown(&'static str),
}

/// The account in front, the one [`run`] runs commands as.
pub fn front() -> Front {
   if RUNNER.get().is_none() {
      return Front::Unknown("the command runner is not located");
   }
   if ORIG_CLIENT_POLL.get().is_none() && ORIG_GET.get().is_none() {
      return Front::Unknown("neither Client::new nor the chat bar's client is hooked");
   }
   let Some(arc) = client() else {
      return Front::NotReady;
   };
   user_of(arc).map_or(
      Front::Unknown("the client's get_state names no user"),
      Front::User,
   )
}

/// Whether Discord's clients are kept as they come up, so their own memory
/// can say which credential each account signs in with.
pub fn clients_kept() -> bool {
   ORIG_CLIENT_POLL.get().is_some() || ORIG_GET.get().is_some()
}

/// How far into a client's `ArcInner` its session is looked for. 2.0.100825
/// keeps it at 0x338 on Linux.
const SESSION_SPAN: usize = 0x800;
/// A longer string is no credential, which keeps a stray match from reading
/// far.
const MAX_CREDENTIAL: usize = 0x400;

/// The credentials Discord's clients signed in as `user` hold right now, read
/// from each client's own memory to be compared and dropped, never logged or
/// kept.
///
/// A client keeps its credential as an `Arc<String>` directly followed by the
/// user id it signs in as, so a slot counts only when that user id sits right
/// after it. Nothing assumes where the pair sits, and a build that splits it
/// pairs no credential, so plugin requests get no session rather than another
/// account's.
pub fn credentials_of(user: &str) -> Vec<Vec<u8>> {
   let Ok(user) = user.parse::<u64>() else {
      return Vec::new();
   };
   let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner).clone();
   kept
      .into_iter()
      .flat_map(|arc| credentials_in(arc, user))
      .collect()
}

/// The `Arc<String>` beside `user` in the client `arc`, which [`keep`] holds
/// alive. Reads go through `read_memory`, so a field Discord swaps meanwhile
/// fails the comparison instead of faulting.
fn credentials_in(arc: usize, user: u64) -> Vec<Vec<u8>> {
   let Some(client) = phoenix_hook::x86::read_memory(arc, SESSION_SPAN) else {
      return Vec::new();
   };
   let words = client
      .as_chunks::<8>()
      .0
      .iter()
      .map(|word| u64::from_le_bytes(*word))
      .collect::<Vec<_>>();
   words
      .windows(2)
      .filter(|pair| pair[1] == user)
      .filter_map(|pair| usize::try_from(pair[0]).ok())
      .filter_map(shared_string)
      .collect()
}

/// The bytes of the `String` in the `ArcInner` at `inner`: the strong and
/// weak counts, then `cap`, `ptr` and `len`.
fn shared_string(inner: usize) -> Option<Vec<u8>> {
   if inner == 0 || !inner.is_multiple_of(8) {
      return None;
   }
   let header = phoenix_hook::x86::read_memory(inner, 0x28).filter(|bytes| bytes.len() == 0x28)?;
   let word = |at: usize| {
      header[at..at + 8]
         .try_into()
         .map_or(0, usize::from_le_bytes)
   };
   let (strong, weak, cap, ptr, len) = (word(0), word(8), word(0x10), word(0x18), word(0x20));
   let shaped = (1..=u32::MAX as usize).contains(&strong)
      && (1..=u32::MAX as usize).contains(&weak)
      && ptr != 0
      && (1..=MAX_CREDENTIAL).contains(&len)
      && len <= cap;
   if !shaped {
      return None;
   }
   phoenix_hook::x86::read_memory(ptr, len).filter(|bytes| bytes.len() == len)
}

/// The client in `kept` signed in as Desktop's main account, cached until the
/// main account changes.
fn main_client(kept: &[usize]) -> Option<usize> {
   let main = phoenix_runtime::store::main_account(&phoenix_runtime::state()?.files_dir())?;
   let cached = MAIN
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .as_ref()
      .filter(|(id, _)| *id == main)
      .map(|&(_, arc)| arc);
   if cached.is_some() {
      return cached;
   }
   let arc = kept
      .iter()
      .copied()
      .find(|&arc| user_of(arc).as_deref() == Some(main.as_str()))?;
   *MAIN.lock().unwrap_or_else(PoisonError::into_inner) = Some((main, arc));
   Some(arc)
}

/// The user `arc` is signed in as, asked once per client.
fn user_of(arc: usize) -> Option<String> {
   let cached = USERS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find(|(client, _)| *client == arc)
      .map(|(_, user)| user.clone());
   if cached.is_some() {
      return cached;
   }
   let user = ask_user(arc)?;
   USERS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .push((arc, user.clone()));
   Some(user)
}

/// The user `arc` is signed in as, from its own `get_state`.
fn ask_user(arc: usize) -> Option<String> {
   #[derive(serde::Deserialize)]
   struct Reply {
      ok: State,
   }
   #[derive(serde::Deserialize)]
   struct State {
      user: User,
   }
   #[derive(serde::Deserialize)]
   struct User {
      id: String,
   }
   let reply = run_on(arc, r#"{"type":"get_state"}"#).ok()?;
   serde_json::from_str::<Reply>(&reply).ok().map(|reply| reply.ok.user.id)
}

unsafe extern "C" fn get_detour(out: *mut u8, client: *const usize, channel: u64) -> *mut u8 {
   if !client.is_null() {
      // SAFETY: `client` is the live `&Client` the composer passes.
      let arc = unsafe { client.read() };
      if arc != 0 {
         if arc != ON_SCREEN.load(Ordering::Relaxed) {
            keep(arc);
            ON_SCREEN.store(arc, Ordering::Release);
            log::debug!("commands: the account on screen's client took over");
            // An account switch redraws the chat bar with the new account's
            // client, before that account sends anything.
            phoenix_runtime::account::nudge_now();
         }
         #[cfg(any(x86_desktop, target_os = "macos"))]
         if let Some(entity) = crate::composer::active_view() {
            crate::redraw::register(
               crate::redraw::Target::Composer { client: arc, channel },
               entity,
            );
         }
      }
   }
   let orig = *ORIG_GET
      .get()
      .expect("the detour only runs once ORIG_GET is set");
   // SAFETY: forwards the getter's arguments.
   unsafe { orig(out, client, channel) }
}

/// Runs `request` (`{"type": name, ...args}`) as the account in front and
/// returns the reply JSON. Keep the client through invalidation because a
/// command can switch the active account. Before sign-in it blocks until a
/// client shows up, for up to [`CLIENT_WAIT`].
pub fn run(request: &str) -> Result<String, Error> {
   let arc = wait_for_client().ok_or(Error::Unavailable)?;
   let reply = run_on(arc, request)?;
   if let Some(channel) = reply_invalidation(request, &reply) {
      invalidate_reply(arc, channel);
   }
   Ok(reply)
}

/// Plugins start before Discord has a client for the signed-in account.
const CLIENT_WAIT: Duration = Duration::from_secs(30);

fn wait_for_client() -> Option<usize> {
   RUNNER.get()?;
   let deadline = Instant::now() + CLIENT_WAIT;
   loop {
      if let Some(arc) = client() {
         return Some(arc);
      }
      if Instant::now() >= deadline {
         return None;
      }
      std::thread::sleep(Duration::from_millis(250));
   }
}

#[cfg(any(x86_desktop, target_os = "macos"))]
fn invalidate_reply(client: usize, channel: u64) {
   crate::redraw::invalidate_or_fallback(&[crate::redraw::Target::Composer { client, channel }]);
}

#[cfg(not(any(x86_desktop, target_os = "macos")))]
fn invalidate_reply(_client: usize, _channel: u64) {
   crate::accessories::invalidate_discord_windows();
}

fn reply_invalidation(request: &str, reply: &str) -> Option<u64> {
   use serde::Deserialize;

   #[derive(Deserialize)]
   #[serde(tag = "type")]
   enum Command {
      #[serde(rename = "set_pending_reply")]
      SetPendingReply { channel_id: Snowflake },
   }

   #[derive(Deserialize)]
   #[serde(untagged)]
   enum Snowflake {
      Number(u64),
      Text(String),
   }

   #[derive(Deserialize)]
   #[serde(deny_unknown_fields)]
   struct Success {
      #[serde(rename = "ok")]
      _ok: serde_json::Value,
   }

   if !reply.trim_start().starts_with('{') {
      return None;
   }
   let Command::SetPendingReply { channel_id } = serde_json::from_str(request).ok()?;
   serde_json::from_str::<Success>(reply).ok()?;
   match channel_id {
      Snowflake::Number(id) => Some(id),
      Snowflake::Text(id) if id.bytes().all(|byte| byte.is_ascii_digit()) => id.parse().ok(),
      Snowflake::Text(_) => None,
   }
}

fn run_on(arc: usize, request: &str) -> Result<String, Error> {
   let runner = *RUNNER.get().ok_or(Error::Unavailable)?;
   // `&Client`, a pointer to the `Arc`.
   let client = AtomicUsize::new(arc);
   let mut cx = Context::from_waker(Waker::noop());
   // SAFETY: the runner copies the request out of the borrowed bytes and
   // takes `client` by reference. Its future is polled once and dropped and
   // freed below before returning, so nothing keeps the waker or either
   // reference.
   let polled = unsafe {
      let future = runner(&raw const client, request.as_ptr(), request.len());
      if future.ptr.is_null() || future.vtable.is_null() {
         return Err(Error::Unavailable);
      }
      let vtable = &*future.vtable;
      let polled = (vtable.poll)(future.ptr, &raw mut cx);
      if let Some(drop) = vtable.drop {
         drop(future.ptr);
      }
      free(future.ptr, vtable.size, vtable.align);
      polled
   };
   if polled.cap == PENDING {
      return Err(Error::Pending);
   }
   // SAFETY: a ready `Vec<u8>` of `len` initialized bytes, freed once copied.
   let reply = unsafe {
      let bytes = if polled.ptr.is_null() || polled.len == 0 {
         Vec::new()
      } else {
         std::slice::from_raw_parts(polled.ptr, polled.len).to_vec()
      };
      free(polled.ptr, polled.cap, 1);
      bytes
   };
   String::from_utf8(reply).map_err(|_| Error::Reply)
}

/// Frees `size` bytes Discord allocated at `ptr`, or leaks them where its
/// deallocator is not located.
///
/// # Safety
///
/// `ptr` is Discord's allocation of `size` bytes at `align`, or `size` is 0.
unsafe fn free(ptr: *mut u8, size: usize, align: usize) {
   if ptr.is_null() || size == 0 {
      return;
   }
   if let (_, Some(dealloc)) = crate::discord::host_allocator() {
      // SAFETY: the caller's allocation, from Discord's own allocator.
      unsafe { dealloc(ptr, size, align) };
   }
}

/// Puts a pending reply to `message` in its channel's chat bar, as the menu's
/// Reply does. Whether it did.
pub fn reply(message: u64) -> bool {
   let Some((channel, author, own)) = crate::js::ui::message_origin(message) else {
      return false;
   };
   let args = serde_json::json!({
      "channel_id": channel.to_string(),
      "reply": {
         "message_id": message.to_string(),
         "author_id": author.to_string(),
         "should_mention": !own,
         "show_mention_toggle": !own,
         "swiped": false,
      },
   });
   phoenix_runtime::discord::command("set_pending_reply", &args.to_string())
      .inspect_err(|err| log::warn!("commands: {err}"))
      .is_ok()
}

#[cfg(test)]
mod tests {
   use super::*;

   const REQUEST: &str =
      r#"{"type":"set_pending_reply","channel_id":"9007199254740993","reply":null}"#;

   #[test]
   fn a_credential_counts_only_beside_its_user_id() {
      let credential = std::sync::Arc::new("a-1".to_owned());
      let inner = std::sync::Arc::as_ptr(&credential) as usize - 0x10;
      // A client's words: something else, the credential, then its user id.
      let mut client = vec![0; SESSION_SPAN / 8];
      client[..5].copy_from_slice(&[7, inner, 42, inner, 43]);
      let arc = client.as_ptr() as usize;
      assert_eq!(credentials_in(arc, 42), vec![b"a-1".to_vec()]);
      assert_eq!(credentials_in(arc, 43), vec![b"a-1".to_vec()]);
      assert_eq!(credentials_in(arc, 7), Vec::<Vec<u8>>::new());
      assert_eq!(credentials_in(arc, 1), Vec::<Vec<u8>>::new());
   }

   #[test]
   fn reply_invalidation_accepts_success_with_string_or_number_snowflake() {
      assert_eq!(
         reply_invalidation(REQUEST, r#"{"ok":null}"#),
         Some(9_007_199_254_740_993)
      );
      let number = r#"{"type":"set_pending_reply","channel_id":18446744073709551615}"#;
      assert_eq!(
         reply_invalidation(number, r#" {"ok":{"updated":true}} "#),
         Some(u64::MAX)
      );
   }

   #[test]
   fn reply_invalidation_rejects_other_commands_and_invalid_channels() {
      for request in [
         r#"{"type":"get_pending_reply","channel_id":"1"}"#,
         r#"{"type":"set_pending_reply"}"#,
         r#"{"type":"set_pending_reply","channel_id":"+1"}"#,
         r#"{"type":"set_pending_reply","channel_id":-1}"#,
         r#"{"type":"set_pending_reply","channel_id":1.0}"#,
         r#"{"type":"set_pending_reply","channel_id":"18446744073709551616"}"#,
         r#"{"type":"set_pending_reply","channel_id":"1","channel_id":"2"}"#,
      ] {
         assert_eq!(reply_invalidation(request, r#"{"ok":null}"#), None);
      }
   }

   #[test]
   fn reply_invalidation_rejects_failure_and_malformed_envelopes() {
      for reply in [
         r#"{"error":"failed"}"#,
         r#"{"ok":null,"error":"failed"}"#,
         r#"{"ok":null,"ok":null}"#,
         r#"{"ok":}"#,
         r#"{"ok":null}false"#,
         r#"{"ok":1e400}"#,
         "[null]",
         "{}",
         "null",
      ] {
         assert_eq!(reply_invalidation(REQUEST, reply), None);
      }
   }
}
