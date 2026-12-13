//! Marks servers read through the server menu's own Mark As Read
//! ([`phoenix_sigs::locate::menu::mark_read`]).

use std::{
   ffi::c_void,
   ptr,
   sync::{
      Mutex,
      OnceLock,
      mpsc,
   },
   time::Duration,
};

use phoenix_runtime::discord::DiscordError;
use phoenix_sigs::locate::menu::MarkRead;

/// `(target, event, window, cx: &mut Context<Workspace>)`, Rust ABI, where
/// `target` is the server id or a named action holding it.
type HandlerFn = unsafe extern "C" fn(*const c_void, *const c_void, *const c_void, *mut c_void);

static HANDLER: OnceLock<(MarkRead, HandlerFn)> = OnceLock::new();

/// The menu's action as Discord's handler reads it: a 24-byte inline string
/// (length in the first byte), then the server id.
#[repr(C)]
struct Action {
   name:  [u8; 24],
   guild: u64,
}

const MARK_GUILD_READ: [u8; 24] = *b"\x0fmark-guild-read\0\0\0\0\0\0\0\0";

/// GPUI's `Context<Workspace>`: the App, then the workspace's `WeakEntity`
/// (entity id, `TypeId`, and a `Weak` on the App-wide ref counts).
type Context = [usize; 5];

/// The main window's workspace context from its last render, with a stale App.
static WORKSPACE: Mutex<Option<Context>> = Mutex::new(None);

/// How long a mark waits for Discord's UI thread to take it.
const WAIT: Duration = Duration::from_secs(5);

/// The request Mark As Read sends.
const ACK: &str = "/read-states/ack-bulk";

/// How long Discord gets to send [`ACK`] once Mark As Read ran.
const ACKED: Duration = Duration::from_secs(10);

pub fn install(ix: &crate::located::LazyIndex<'_>) {
   match crate::located::MARK_READ.get(ix) {
      Ok(found) => {
         let (MarkRead::Action(handler) | MarkRead::Row(handler)) = found;
         // SAFETY: the located handler, whose Rust-ABI signature `HandlerFn`
         // spells for its four pointer arguments.
         let call = unsafe { std::mem::transmute::<usize, HandlerFn>(handler) };
         let _ = HANDLER.set((found, call));
      },
      Err(err) => log::warn!("mark read: {err}"),
   }
}

/// Keeps the workspace half of `cx`, the main window's live
/// `Context<Workspace>`.
///
/// # Safety
///
/// `cx` points at a live `Context<Workspace>` during its render.
pub unsafe fn observe_workspace(cx: *const c_void) {
   if cx.is_null() {
      return;
   }
   // SAFETY: the caller hands a live Context, which is these five words.
   let context = unsafe { cx.cast::<Context>().read() };
   *WORKSPACE
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(context);
}

/// Runs Mark As Read for each of `guilds` on Discord's UI thread, which
/// acks them the way the menu row does, and returns once Discord's ack went
/// through.
pub fn mark_read(guilds: &[u64]) -> Result<(), DiscordError> {
   let (shape, handler) = *HANDLER.get().ok_or(DiscordError::NotInBuild {
      what: "the server menu's Mark As Read",
   })?;
   let guilds = guilds.to_vec();
   let acked = phoenix_runtime::discord::await_response("POST", ACK);
   let (done, ran) = mpsc::channel();
   let task = Box::new(move |app: *mut c_void| {
      let held = *WORKSPACE
         .lock()
         .unwrap_or_else(std::sync::PoisonError::into_inner);
      let Some(mut context) = held else {
         let _ = done.send(Err(DiscordError::NoWindow));
         return;
      };
      context[0] = app.addr();
      // SAFETY: `app` is the live App inside an update on the UI thread, and
      // the entity id follows the App pointer in the Context.
      if !unsafe { crate::redraw::is_entity_live(app, (&raw const context[1]).cast()) } {
         let _ = done.send(Err(DiscordError::NoWindow));
         return;
      }
      for &guild in &guilds {
         let action = Action {
            name: MARK_GUILD_READ,
            guild,
         };
         let target: *const c_void = match shape {
            MarkRead::Action(_) => (&raw const action).cast(),
            MarkRead::Row(_) => (&raw const guild).cast(),
         };
         // SAFETY: the Context holds this update's App and a live workspace,
         // whose Weak shares the App-wide ref counts, so a clone stays valid.
         // Mark As Read reads neither the event nor the window.
         unsafe { handler(target, ptr::null(), ptr::null(), (&raw mut context).cast()) };
      }
      let _ = done.send(Ok(()));
   });
   if !crate::redraw::with_app(task) {
      return Err(DiscordError::NoWindow);
   }
   ran.recv_timeout(WAIT)
      .map_err(|_| DiscordError::NoWindow)??;
   match acked.recv_timeout(ACKED) {
      Ok(status) if (200..300).contains(&status) => Ok(()),
      Ok(status) => {
         Err(DiscordError::Network {
            path:    ACK.to_owned(),
            message: format!("Discord answered {status}"),
         })
      },
      Err(_) => Err(DiscordError::NotSent { path: ACK }),
   }
}
