//! Each libdiscord client `Client::new` builds, one per signed-in account,
//! kept so a plugin's request goes out with the session of the account in
//! front and never another's.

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
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::http;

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

static ORIG_CLIENT_POLL: OnceLock<ClientPollFn> = OnceLock::new();
/// Every client seen, each holding one strong count.
static KEPT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("http::client_new", || http::client_new(ix)) {
      // SAFETY: runs from `prepare` before Discord builds a client, and
      // `client_poll_detour` has the poll's Rust-ABI signature.
      Ok(poll) => {
         if let Some(orig) = unsafe {
            crate::hook::<ClientPollFn>(
               image,
               poll,
               client_poll_detour as *const () as usize,
               "clients: Client::new hook failed",
            )
         } {
            let _ = ORIG_CLIENT_POLL.set(orig);
         }
      },
      Err(err) => log::warn!("clients: {err}"),
   }
}

unsafe fn client_poll_detour(future: *mut u8, cx: *mut c_void) -> ClientPoll {
   let orig = *ORIG_CLIENT_POLL
      .get()
      .expect("the detour only runs once ORIG_CLIENT_POLL is set");
   // SAFETY: forwards the poll's arguments.
   let polled = unsafe { orig(future, cx) };
   if polled.variant == CLIENT_OK && polled.value != 0 {
      keep(polled.value);
      log::info!("clients: a client is ready");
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

/// Whether Discord's clients are kept as they come up, so their own memory
/// can say which credential each account signs in with.
pub fn kept() -> bool {
   ORIG_CLIENT_POLL.get().is_some()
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

#[cfg(test)]
mod tests {
   use super::*;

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
}
