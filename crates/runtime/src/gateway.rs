use std::{
   cell::Cell,
   ffi::c_void,
   panic::{
      self,
      AssertUnwindSafe,
   },
   slice,
   str,
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      PoisonError,
      Weak,
      atomic::{
         AtomicBool,
         AtomicU8,
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
   },
   time::{
      Duration,
      Instant,
   },
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::{
   cell::RefCell,
   rc::Rc,
};

use phoenix_hook::image::Image;
use phoenix_sigs::{
   GATEWAY_HANDLER_FIELD,
   GatewayEvent,
   GatewayHandler,
   HandlerResult,
   REST_WORDS,
   RawStr,
   index::Isa,
   registry::{
      EventId,
      GatewayRegistry,
   },
};

use crate::{
   Error,
   STATE,
   State,
   js::Before,
   wasm::{
      imports::{
         Parsed,
         Rewritten,
      },
      session::Session,
   },
};

/// The registry's original handlers, in [`GatewayRegistry::iter`] order, and
/// which events a plugin listens to.
struct Gateway {
   registry:  GatewayRegistry,
   /// The handlers' addresses, retargeted to a trampoline when the handler
   /// itself is hooked too ([`call_handler_through`]).
   originals: Vec<AtomicUsize>,
   hooked:    Vec<AtomicU8>,
   /// What this build's handlers return for success.
   ok:        usize,
}

static GATEWAY: OnceLock<Gateway> = OnceLock::new();

impl Gateway {
   fn original(&self, id: EventId) -> GatewayHandler {
      let addr = self.originals[id.index()].load(Ordering::Acquire);
      // SAFETY: a registry handler or the trampoline to one, both with the
      // handler ABI.
      unsafe { std::mem::transmute::<usize, GatewayHandler>(addr) }
   }
}

/// The detour for platforms that also hook a handler's own entry directly.
///
/// Some hosts call a handler past the registry (macOS deletes your own message
/// that way). Expects the hooked handler's trampoline in the fourth argument
/// (`x3` on arm64) so events missing from the registry still run Discord's
/// handler.
#[must_use]
pub fn entry_detour_with_fallback() -> usize {
   detour_with_fallback as *const () as usize
}

/// Every distinct handler the registry holds, for a platform that hooks their
/// entries too.
#[must_use]
pub fn handlers() -> Vec<usize> {
   let Some(gateway) = GATEWAY.get() else {
      return Vec::new();
   };
   let mut handlers: Vec<usize> = gateway
      .registry
      .iter()
      .map(|(_, entry)| entry.handler)
      .collect();
   handlers.sort_unstable();
   handlers.dedup();
   handlers
}

/// Calls `handler`'s events through `trampoline` from now on, once the
/// platform hooked `handler`'s entry to [`entry_detour_with_fallback`].
pub fn call_handler_through(handler: usize, trampoline: usize) {
   let Some(gateway) = GATEWAY.get() else {
      return;
   };
   for (id, entry) in gateway.registry.iter() {
      if entry.handler == handler {
         gateway.originals[id.index()].store(trampoline, Ordering::Release);
      }
   }
}
/// Events plugins fed Phoenix from outside a hook. Each runs ahead of the next
/// handler call on any store its injected frame has not reached yet.
static QUEUE: Mutex<Vec<Queued>> = Mutex::new(Vec::new());
static QUEUED: AtomicBool = AtomicBool::new(false);
static NEXT_QUEUED_ID: AtomicU64 = AtomicU64::new(1);
/// How long a queued event waits for each signed-in account's store. Desktop
/// keeps one store and one gateway per account, and nothing here tells which
/// account an event was meant for, so every store that handles an event in
/// that time gets it once, and stores without its channel or message ignore it.
const QUEUE_TTL: Duration = Duration::from_secs(60);
/// How long a platform may deliver an injected frame for a queued event: short
/// so a frame queued while no socket is open cannot land on the next one's
/// handshake, and strictly shorter than [`QUEUE_TTL`] so a late frame still
/// finds its entry.
const DELIVER_WINDOW: Duration = Duration::from_secs(10);
const _: () = assert!(QUEUE_TTL.as_secs() > DELIVER_WINDOW.as_secs() + 30);

struct Queued {
   id:       u64,
   event:    EventId,
   data:     String,
   at:       Instant,
   /// The stores it already ran on.
   done:     Vec<usize>,
   /// The stores whose injected frame for this entry already reached
   /// [`run_detour`].
   mirrored: Vec<usize>,
}

/// The key [`mark`] puts first in an injected frame's payload. Discord never
/// sends it, so a payload carrying it is ours whatever else it holds.
const MARK: &str = "\"sunbird_queued\":";

/// `data` with the queued entry's id as its first key, so [`marked`] can tell
/// the injected frame from a real event with the same payload.
fn mark(id: u64, data: &str) -> Option<String> {
   let rest = data.trim().strip_prefix('{')?;
   Some(if rest.trim_start().starts_with('}') {
      format!("{{{MARK}{id}}}")
   } else {
      format!("{{{MARK}{id},{rest}")
   })
}

/// The id [`mark`] put in `data`.
fn marked(data: &str) -> Option<u64> {
   let rest = data.trim_start().strip_prefix('{')?.strip_prefix(MARK)?;
   let end = rest.find([',', '}'])?;
   rest[..end].parse().ok()
}

// identify (2) and resume (6) carry session creds, never expose them to plugins
pub const BLOCKED_SEND_OPS: [u32; 2] = [2, 6];

#[derive(Debug, PartialEq, Eq)]
pub enum SendAction {
   Pass,
   Drop,
   Replace(String),
}

/// What the gateway hooks did to an event, for the observers `libdiscord`
/// notifies after its reducer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub enum ObserverAction {
   Pass,
   Drop,
   Replace(Rc<str>),
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct Rewrite {
   name:   String,
   data:   usize,
   action: ObserverAction,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
thread_local! {
   static REWRITE: RefCell<Option<Rewrite>> = const { RefCell::new(None) };
}

/// What [`run_detour`] did on this thread to the event `name` whose payload
/// Discord holds at `data`.
#[must_use]
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn observer_action(name: &[u8], data: *const u8) -> ObserverAction {
   REWRITE.with_borrow(|rewrite| {
      match rewrite {
         Some(rewrite) if rewrite.data == data as usize && rewrite.name.as_bytes() == name => {
            rewrite.action.clone()
         },
         _ => ObserverAction::Pass,
      }
   })
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn record_rewrite(name: &str, event: &GatewayEvent, action: ObserverAction) {
   REWRITE.set(Some(Rewrite {
      name: name.to_owned(),
      data: event.data.ptr as usize,
      action,
   }));
}

/// Who runs a send hook.
pub(crate) enum SendHandler {
   /// A `phoenix.gateway.onSend` function, which the JS engine keeps by the
   /// hook's id.
   Js,
   /// A wasm plugin's `gateway-send.intercept`, answered by its
   /// `gateway-send-handler`.
   Wasm {
      session: Weak<Session>,
      tag:     u32,
   },
}

struct SendHook {
   id:      u64,
   plugin:  String,
   op:      u32,
   handler: SendHandler,
}

/// A wasm send hook that matched a frame.
pub(crate) struct WasmSend {
   pub(crate) id:      u64,
   pub(crate) plugin:  String,
   pub(crate) session: Weak<Session>,
   pub(crate) tag:     u32,
}

/// The send hooks that match one opcode, by engine, each in registration order.
#[derive(Default)]
pub(crate) struct MatchedSends {
   pub(crate) js:   Vec<u64>,
   pub(crate) wasm: Vec<WasmSend>,
}

static SEND_HOOKS: LazyLock<Mutex<Vec<SendHook>>> = LazyLock::new(Mutex::default);
static SEND_HOOK_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT_SEND_HOOK_ID: AtomicU64 = AtomicU64::new(1);

/// `None` for an opcode in [`BLOCKED_SEND_OPS`].
pub(crate) fn register_send_hook(plugin: &str, op: u32, handler: SendHandler) -> Option<u64> {
   if BLOCKED_SEND_OPS.contains(&op) {
      return None;
   }
   let id = NEXT_SEND_HOOK_ID.fetch_add(1, Ordering::Relaxed);
   let mut list = SEND_HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
   list.push(SendHook {
      id,
      plugin: plugin.to_owned(),
      op,
      handler,
   });
   SEND_HOOK_COUNT.store(list.len(), Ordering::Release);
   drop(list);
   Some(id)
}

pub fn unregister_send_hook(id: u64) {
   let mut list = SEND_HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
   list.retain(|hook| hook.id != id);
   SEND_HOOK_COUNT.store(list.len(), Ordering::Release);
}

/// Whether hook `id` is still registered, since a plugin can drop its hook
/// while a frame matched earlier is on its way to it.
pub(crate) fn send_hook_registered(id: u64) -> bool {
   SEND_HOOKS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .any(|hook| hook.id == id)
}

/// Unhooks JS plugin `plugin`'s `onSend` hooks. A wasm plugin's go with its
/// store.
pub fn forget_send_hooks(plugin: &str) {
   let mut list = SEND_HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
   list.retain(|hook| !(hook.plugin == plugin && matches!(hook.handler, SendHandler::Js)));
   SEND_HOOK_COUNT.store(list.len(), Ordering::Release);
}

#[must_use]
pub(crate) fn matching_send_hooks(op: u32) -> MatchedSends {
   let mut matched = MatchedSends::default();
   if SEND_HOOK_COUNT.load(Ordering::Acquire) == 0 {
      return matched;
   }
   let list = SEND_HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
   for hook in list.iter().filter(|hook| hook.op == op) {
      match &hook.handler {
         SendHandler::Js => matched.js.push(hook.id),
         SendHandler::Wasm { session, tag } => {
            matched.wasm.push(WasmSend {
               id:      hook.id,
               plugin:  hook.plugin.clone(),
               session: session.clone(),
               tag:     *tag,
            });
         },
      }
   }
   drop(list);
   matched
}

#[derive(serde::Deserialize)]
struct FrameOp {
   op: u32,
}

/// Runs the JS send hooks for the frame's opcode, then the wasm ones on what
/// they left.
#[must_use]
pub fn observe_send(frame_json: &str) -> SendAction {
   if SEND_HOOK_COUNT.load(Ordering::Acquire) == 0 || IN_JS.get() {
      return SendAction::Pass;
   }
   let Ok(FrameOp { op }) = serde_json::from_str::<FrameOp>(frame_json) else {
      return SendAction::Pass;
   };
   let MatchedSends { js, wasm } = matching_send_hooks(op);
   let js = if js.is_empty() {
      SendAction::Pass
   } else {
      STATE
         .get()
         .and_then(|state| {
            run_js(state, |engine| {
               Ok(engine.intercept_gateway_send(&js, op, frame_json))
            })
         })
         .unwrap_or(SendAction::Pass)
   };
   if wasm.is_empty() {
      return js;
   }
   let frame = match &js {
      SendAction::Drop => return SendAction::Drop,
      SendAction::Pass => frame_json,
      SendAction::Replace(frame) => frame,
   };
   match guarded(|| crate::wasm::imports::intercept_gateway_send(&wasm, op, frame)) {
      Some(SendAction::Pass) | None => js,
      Some(action) => action,
   }
}

thread_local! {
   #[allow(
      clippy::missing_const_for_thread_local,
      reason = "fires on Android only, where the initializer is already const"
   )]
   static IN_JS: Cell<bool> = const { Cell::new(false) };
   #[allow(
      clippy::missing_const_for_thread_local,
      reason = "fires on Android only, where the initializer is already const"
   )]
   static HANDLING: Cell<Option<Handling>> = const { Cell::new(None) };
}

/// The host's handler arguments for the event whose hooks are running, so a
/// hook can feed Phoenix another event on the same store thread.
#[derive(Clone, Copy)]
struct Handling {
   rest:  [u64; REST_WORDS],
   store: *mut c_void,
   ctx:   *mut c_void,
}

/// Points every registry entry at `detour`.
///
/// Phoenix looks handlers up in the registry on each dispatch, so a pointer
/// swap catches every event without patching code, and events no plugin
/// listens to cost one atomic load.
pub fn swap(
   image: &Image<'static>,
   registry: GatewayRegistry,
) -> Result<&'static GatewayRegistry, Error> {
   let writes = registry
      .iter()
      .flat_map(|(_, entry)| {
         entry
            .slots
            .iter()
            .map(|&slot| (slot + GATEWAY_HANDLER_FIELD, detour as *const () as usize))
      })
      .collect::<Vec<(usize, usize)>>();
   let originals = registry
      .iter()
      .map(|(_, entry)| AtomicUsize::new(entry.handler))
      .collect();
   let hooked = registry.iter().map(|_| AtomicU8::new(0)).collect();
   let ok = registry
      .ok_word(image, Isa::HOST)
      .and_then(|word| usize::try_from(word).map_err(|err| err.to_string()))
      .map_err(Error::OkWord)?;

   GATEWAY
      .set(Gateway {
         registry,
         originals,
         hooked,
         ok,
      })
      .map_err(|_| Error::AlreadyStarted)?;
   let gateway = GATEWAY.get().expect("GATEWAY was set above");

   // SAFETY: the slots are the handler fields of registry entries in `image`,
   // and the host has not started dispatching while its constructors are
   // pending.
   let previous = unsafe { image.swap_words(&writes) }?;
   let expected = gateway
      .registry
      .iter()
      .flat_map(|(_, entry)| entry.slots.iter().map(move |_| entry));
   for (entry, found) in expected.zip(previous) {
      if found != entry.handler {
         return Err(Error::SwapConflict {
            event: entry.name.clone(),
            expected: entry.handler,
            found,
         });
      }
   }
   Ok(&gateway.registry)
}

/// Runs `data` through Phoenix's own handler for `event`, skipping the
/// plugins. Returns whether the handler accepted it.
pub fn dispatch(event: EventId, data: &str) -> Option<bool> {
   let gateway = GATEWAY
      .get()
      .expect("start swaps the registry before plugins load");
   let handling = HANDLING.get()?;
   let name = &gateway.registry.entry(event).name;
   let synthetic = GatewayEvent {
      name: RawStr {
         ptr: name.as_ptr(),
         len: name.len(),
      },
      data: RawStr {
         ptr: data.as_ptr(),
         len: data.len(),
      },
      rest: handling.rest,
   };

   // SAFETY: `handling` holds the arguments of a handler call still on this
   // thread's stack, and the event borrows strings that outlive the call.
   let original = gateway.original(event);
   let result = unsafe { original(handling.store, &raw const synthetic, handling.ctx) };
   Some(result.is(gateway.ok))
}

/// The live registry entry named `name`, like `MESSAGE_CREATE`.
pub fn event(name: &str) -> Option<EventId> {
   GATEWAY.get()?.registry.id(name)
}

/// The host's original handler address for gateway event `name`.
pub fn original_handler(name: &str) -> Option<usize> {
   let gateway = GATEWAY.get()?;
   let id = gateway.registry.id(name)?;
   Some(gateway.registry.entry(id).handler)
}

/// Runs `MESSAGE_DELETE`'s `before` hooks, from either plugin engine, for a
/// same-client optimistic delete. Returns `true` when a plugin requested
/// dropping the deletion.
pub fn check_optimistic_delete(channel_id: u64, message_id: u64) -> bool {
   let Some(gateway) = GATEWAY.get() else {
      return false;
   };
   let Some(id) = gateway.registry.id("MESSAGE_DELETE") else {
      return false;
   };
   let owners = gateway.owners(id);
   if owners == 0 || IN_JS.get() {
      return false;
   }
   let Some(state) = STATE.get() else {
      return false;
   };
   let json = format!("{{\"id\":\"{message_id}\",\"channel_id\":\"{channel_id}\"}}");
   matches!(
      before_all(state, owners, id, "MESSAGE_DELETE", &json).0,
      Before::Drop
   )
}

/// Runs plugin hooks on `data` for an event Phoenix's session applies without
/// the registry, like `READY`, and returns the replacement JSON.
///
/// Its `after` hooks run before Phoenix applies it, and it cannot be dropped.
pub fn intercept(event: EventId, data: &str) -> Option<String> {
   let gateway = GATEWAY.get()?;
   let owners = gateway.owners(event);
   if owners == 0 || IN_JS.get() {
      return None;
   }
   let state = STATE.get()?;
   let name = &gateway.registry.entry(event).name;
   let (before, parsed) = before_all(state, owners, event, name, data);
   let replaced = match before {
      Before::Keep => None,
      Before::Drop => {
         log::warn!("gateway: {name} cannot be dropped, it went through");
         None
      },
      Before::Replace(json) => Some(json),
   };
   let applied = replaced.as_deref().unwrap_or(data);
   after_all(state, owners, event, name, applied, true, parsed);
   replaced
}

/// Runs plugin `after` hooks on `data` for an event Phoenix's session applies
/// without the registry where no rewrite reaches it, like `READY_SUPPLEMENTAL`.
pub fn observe(event: EventId, data: &str) {
   let Some(gateway) = GATEWAY.get() else {
      return;
   };
   let owners = gateway.owners(event);
   if owners == 0 || IN_JS.get() {
      return;
   }
   let Some(state) = STATE.get() else {
      return;
   };
   let name = &gateway.registry.entry(event).name;
   after_all(state, owners, event, name, data, true, None);
}

/// Whether a plugin hooks `event`.
pub fn listened(event: EventId) -> bool {
   GATEWAY
      .get()
      .is_some_and(|gateway| gateway.hooked[event.index()].load(Ordering::Acquire) != 0)
}

/// Runs `data` through Phoenix's own handler for `event`, once in each
/// signed-in account's store, right away where the platform can inject it.
pub fn enqueue(event: EventId, data: String) {
   let id = NEXT_QUEUED_ID.fetch_add(1, Ordering::Relaxed);
   let delivery = GATEWAY
      .get()
      .map(|gateway| gateway.registry.entry(event).name.as_str())
      .zip(crate::platform())
      .zip(mark(id, &data));
   let at = Instant::now();
   let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
   queue.push(Queued {
      id,
      event,
      data,
      at,
      done: Vec::new(),
      mirrored: Vec::new(),
   });
   // Under the lock, so a flush racing this cannot clear it afterwards.
   QUEUED.store(true, Ordering::Release);
   drop(queue);
   if let Some(((name, platform), marked)) = delivery {
      platform.deliver(name, &marked, at + DELIVER_WINDOW);
   }
}

/// How an event arriving at [`run_detour`] relates to [`QUEUE`] for this store.
#[derive(Debug, PartialEq, Eq)]
enum Arrival {
   /// The injected frame of a queued event that has not run on this store
   /// yet, with the payload it was queued with.
   Queued(String),
   /// An injected frame whose event already ran on this store, ahead of an
   /// earlier event, or whose entry expired.
   Spent,
   /// A gateway event Discord sent.
   Other,
}

fn drain_queue(
   queue: &mut Vec<Queued>,
   incoming: Option<(EventId, &str)>,
   store: usize,
   now: Instant,
) -> (Arrival, Vec<(EventId, String)>) {
   queue.retain(|queued| now.saturating_duration_since(queued.at) < QUEUE_TTL);

   let (arrival, flush_len) = match incoming.and_then(|(event, data)| Some((event, marked(data)?)))
   {
      None => (Arrival::Other, queue.len()),
      Some((event, id)) => {
         let Some((index, queued)) = queue
            .iter_mut()
            .enumerate()
            .find(|(_, queued)| queued.id == id && queued.event == event)
         else {
            return (Arrival::Spent, Vec::new());
         };
         let spent = queued.mirrored.contains(&store) || queued.done.contains(&store);
         queued.mirrored.push(store);
         if spent {
            return (Arrival::Spent, Vec::new());
         }
         queued.done.push(store);
         // Only flush entries enqueued ahead of a matched frame so later queued
         // events keep FIFO order and run on their own injected frames.
         (Arrival::Queued(queued.data.clone()), index)
      },
   };

   let due = queue[..flush_len]
      .iter_mut()
      .filter(|queued| !queued.done.contains(&store))
      .map(|queued| {
         queued.done.push(store);
         (queued.event, queued.data.clone())
      })
      .collect();

   (arrival, due)
}

/// Runs what `store` has not had yet of the queue ahead of `incoming`, and
/// reports whether `incoming` itself came from the queue.
fn flush(
   gateway: &Gateway,
   store: *mut c_void,
   ctx: *mut c_void,
   rest: [u64; REST_WORDS],
   incoming: Option<(EventId, &str)>,
) -> Arrival {
   let (arrival, due) = {
      let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
      let result = drain_queue(&mut queue, incoming, store.addr(), Instant::now());
      // Under the lock, so an enqueue racing this always leaves it set.
      QUEUED.store(!queue.is_empty(), Ordering::Release);
      result
   };
   for (event, data) in due {
      let name = &gateway.registry.entry(event).name;
      let synthetic = GatewayEvent {
         name: RawStr {
            ptr: name.as_ptr(),
            len: name.len(),
         },
         data: RawStr {
            ptr: data.as_ptr(),
            len: data.len(),
         },
         rest,
      };
      // SAFETY: `store` and `ctx` are the arguments of the handler call this
      // runs inside, and the event borrows strings that outlive the call.
      let original = gateway.original(event);
      if unsafe { original(store, &raw const synthetic, ctx) }.is(gateway.ok) {
         continue;
      }
      log::warn!("Phoenix rejected a queued {name}");
   }
   arrival
}

/// The plugin engine a gateway hook belongs to.
#[derive(Clone, Copy, Debug)]
pub enum Owner {
   Js   = 1,
   Wasm = 2,
}

impl Owner {
   /// Whether `owners`, an event's hooked bits, include this engine.
   const fn among(self, owners: u8) -> bool {
      owners & self as u8 != 0
   }
}

impl Gateway {
   /// Which engines hook `event`, as [`Owner`] bits.
   fn owners(&self, event: EventId) -> u8 {
      self.hooked[event.index()].load(Ordering::Acquire)
   }
}

/// Routes `event` through `owner`'s plugins.
pub fn install(event: EventId, owner: Owner) {
   let gateway = GATEWAY
      .get()
      .expect("start swaps the registry before plugins load");
   if gateway.hooked[event.index()].fetch_or(owner as u8, Ordering::AcqRel) == 0 {
      log::info!("hooked {}", gateway.registry.entry(event).name);
   }
}

/// Stops routing `event` through `owner`'s plugins, and sends it straight to
/// Phoenix once no engine listens.
pub fn uninstall(event: EventId, owner: Owner) {
   let gateway = GATEWAY
      .get()
      .expect("start swaps the registry before plugins load");
   if gateway.hooked[event.index()].fetch_and(!(owner as u8), Ordering::AcqRel) == owner as u8 {
      log::info!("unhooked {}", gateway.registry.entry(event).name);
   }
}

/// Whether the JS engine runs for an event hooked by `owners`. Promise jobs
/// a drain ran out of budget for wait for the next entry, so they still get
/// one.
fn runs_js(owners: u8) -> bool {
   Owner::Js.among(owners) || crate::js::jobs_left()
}

/// Runs the before-hooks of each engine in `owners` on `data`: the JS plugins
/// first, then the wasm ones on what the JS plugins left. Returns the wasm
/// hooks' tree of the text the event goes on with, when they parsed it.
fn before_all(
   state: &State,
   owners: u8,
   id: EventId,
   name: &str,
   data: &str,
) -> (Before, Option<Parsed>) {
   let js = if runs_js(owners) {
      run_js(state, |engine| engine.before(id, name, data)).unwrap_or(Before::Keep)
   } else {
      Before::Keep
   };
   wasm_before(Owner::Wasm.among(owners), id, name, data, js)
}

fn wasm_before(
   wasm: bool,
   id: EventId,
   name: &str,
   data: &str,
   js: Before,
) -> (Before, Option<Parsed>) {
   let js = match js {
      Before::Drop => return (Before::Drop, None),
      Before::Keep => None,
      Before::Replace(json) => Some(json),
   };
   let rewritten = if wasm {
      guarded(|| crate::wasm::imports::before(id, name, js.as_deref().unwrap_or(data)))
         .unwrap_or(Rewritten::Kept(None))
   } else {
      Rewritten::Kept(None)
   };
   let (json, parsed) = match rewritten {
      Rewritten::Dropped => return (Before::Drop, None),
      Rewritten::Kept(parsed) => (js, parsed),
      Rewritten::Replaced(json, parsed) => (Some(json), parsed),
   };
   match json {
      Some(json) if json != data => (Before::Replace(json), parsed),
      _ => (Before::Keep, parsed),
   }
}


fn after_all(
   state: &State,
   owners: u8,
   id: EventId,
   name: &str,
   data: &str,
   ok: bool,
   parsed: Option<Parsed>,
) {
   if runs_js(owners) {
      run_js(state, |engine| engine.after(id, name, data, ok));
   }
   if Owner::Wasm.among(owners) {
      guarded(|| crate::wasm::imports::after(id, name, data, parsed));
   }
}

unsafe extern "C" fn detour(
   store: *mut c_void,
   event: *const GatewayEvent,
   ctx: *mut c_void,
) -> HandlerResult {
   // SAFETY: forwarded from the registry caller.
   unsafe { run_detour(store, event, ctx, None) }
}

unsafe extern "C" fn detour_with_fallback(
   store: *mut c_void,
   event: *const GatewayEvent,
   ctx: *mut c_void,
   fallback: usize,
) -> HandlerResult {
   let fallback = (fallback != 0).then(|| {
      // SAFETY: `fallback` is the hooked handler's own trampoline.
      unsafe { std::mem::transmute::<usize, GatewayHandler>(fallback) }
   });
   // SAFETY: forwarded from the directly hooked handler's caller.
   unsafe { run_detour(store, event, ctx, fallback) }
}

/// Records gateway event `name` in the debug event log while the shell
/// listens.
fn trace(name: &str, data: Option<&str>) {
   if crate::remote::listening() {
      crate::remote::record(&crate::remote::Trace::Gateway {
         event: name,
         bytes: data.map_or(0, str::len),
         about: data.map_or_else(crate::remote::About::default, crate::remote::About::of),
      });
   }
}

unsafe fn run_detour(
   store: *mut c_void,
   event: *const GatewayEvent,
   ctx: *mut c_void,
   fallback: Option<GatewayHandler>,
) -> HandlerResult {
   #[cfg(not(any(target_os = "android", target_os = "ios")))]
   REWRITE.set(None);
   let gateway = GATEWAY
      .get()
      .expect("slots point here only after GATEWAY is set");
   // SAFETY: the host passes a live event for the duration of the call.
   let event = unsafe { &*event };
   if let Some(platform) = crate::platform() {
      platform.gateway(store);
   }
   // SAFETY: name is a borrowed string that outlives the call.
   let name = unsafe { text(event.name) };
   // SAFETY: data is a borrowed string that outlives the call.
   let data = || unsafe { text(event.data) };
   let resolved = name.and_then(|name| Some((gateway.registry.id(name)?, name)));
   let incoming = resolved.and_then(|(id, _)| Some((id, data()?)));
   // A frame of ours that outlived its entry still has to be dropped.
   let arrival = if QUEUED.load(Ordering::Acquire)
      || incoming.is_some_and(|(_, data)| marked(data).is_some())
   {
      flush(gateway, store, ctx, event.rest, incoming)
   } else {
      Arrival::Other
   };
   let Some((id, name)) = resolved else {
      if let Some(fallback) = fallback {
         log::warn!("gateway event without a registry entry, forwarding to original handler");
         // SAFETY: `fallback` is the trampoline for the directly hooked handler.
         return unsafe { fallback(store, event, ctx) };
      }
      log::error!("gateway event without a registry entry, dropped");
      return HandlerResult::ok(gateway.ok);
   };
   let original = fallback.unwrap_or_else(|| gateway.original(id));
   // SAFETY: forwarded to the hooked handler unchanged or with replaced data.
   let call = |event: &GatewayEvent| unsafe { original(store, event, ctx) };
   match arrival {
      Arrival::Queued(json) => {
         let queued = GatewayEvent {
            data: RawStr {
               ptr: json.as_ptr(),
               len: json.len(),
            },
            ..*event
         };
         return call(&queued);
      },
      Arrival::Spent => {
         #[cfg(not(any(target_os = "android", target_os = "ios")))]
         record_rewrite(name, event, ObserverAction::Drop);
         return HandlerResult::ok(gateway.ok);
      },
      Arrival::Other => {},
   }
   trace(name, data());
   match (name, data()) {
      ("READY_SUPPLEMENTAL", Some(json)) => crate::presence::ready_supplemental(json),
      ("PRESENCE_UPDATE", Some(json)) => crate::presence::presence_update(json),
      _ => {},
   }

   let owners = gateway.owners(id);
   let (true, Some(state), false) = (owners != 0, STATE.get(), IN_JS.get()) else {
      return call(event);
   };
   let Some(data) = data() else {
      return call(event);
   };
   HANDLING.set(Some(Handling {
      store,
      ctx,
      rest: event.rest,
   }));
   let original_data = data;
   let (before, parsed) = before_all(state, owners, id, name, data);
   let (result, data) = match &before {
      Before::Drop => {
         #[cfg(not(any(target_os = "android", target_os = "ios")))]
         record_rewrite(name, event, ObserverAction::Drop);
         HANDLING.set(None);
         return HandlerResult::ok(gateway.ok);
      },
      Before::Keep => (call(event), data),
      Before::Replace(json) => {
         #[cfg(not(any(target_os = "android", target_os = "ios")))]
         record_rewrite(name, event, ObserverAction::Replace(json.as_str().into()));
         let replaced = GatewayEvent {
            data: RawStr {
               ptr: json.as_ptr(),
               len: json.len(),
            },
            ..*event
         };
         (call(&replaced), json.as_str())
      },
   };
   if let (Before::Replace(json), "MESSAGE_CREATE" | "MESSAGE_UPDATE") = (&before, name) {
      remember_original(original_data, json);
   }
   after_all(state, owners, id, name, data, result.is(gateway.ok), parsed);
   HANDLING.set(None);
   result
}

#[derive(serde::Deserialize)]
struct Posted<'a> {
   #[serde(borrow)]
   content: Option<std::borrow::Cow<'a, str>>,
}

/// Tells the platform a message's text from before and after the plugin
/// hooks, when they changed it. Text a hook emptied is left out: the edit box
/// is empty whenever nothing is typed, so restoring from `""` would refill it
/// after every send.
fn remember_original(before: &str, after: &str) {
   let (Ok(before), Ok(after)) = (
      serde_json::from_str::<Posted<'_>>(before),
      serde_json::from_str::<Posted<'_>>(after),
   ) else {
      return;
   };
   if let (Some(original), Some(shown)) = (before.content, after.content)
      && original != shown
      && !shown.trim().is_empty()
      && let Some(platform) = crate::platform()
   {
      platform.rewritten(original.into_owned(), shown.into_owned());
   }
}

/// # Safety
///
/// `raw` describes live bytes.
unsafe fn text<'a>(raw: RawStr) -> Option<&'a str> {
   if raw.ptr.is_null() {
      return None;
   }
   // SAFETY: forwarded from the caller.
   str::from_utf8(unsafe { slice::from_raw_parts(raw.ptr, raw.len) }).ok()
}

/// Runs `work` on the engine, logging JS errors and panics instead of unwinding
/// into the host.
fn run_js<T>(
   state: &State,
   work: impl FnOnce(&mut crate::js::Engine) -> Result<T, Error>,
) -> Option<T> {
   let outcome = guarded(|| {
      let mut engine = state
         .js
         .lock()
         .unwrap_or_else(std::sync::PoisonError::into_inner);
      work(&mut engine)
   })?;
   outcome.inspect_err(|err| log::error!("{err}")).ok()
}

/// Runs a plugin hook, logging a panic instead of unwinding into the host.
/// Nested gateway calls made while it runs go straight to the original.
fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
   IN_JS.set(true);
   let outcome = panic::catch_unwind(AssertUnwindSafe(work));
   IN_JS.set(false);
   outcome
      .inspect_err(|_| log::error!("a gateway hook panicked, the event went through unmodified"))
      .ok()
}

#[cfg(test)]
mod tests {
   use phoenix_sigs::registry::GatewayEntry;

   use super::*;

   fn event_ids() -> (EventId, EventId) {
      let entry = |name: &str| {
         GatewayEntry {
            name:    name.to_owned(),
            slots:   Vec::new(),
            handler: 0,
         }
      };
      let registry =
         GatewayRegistry::from_entries(vec![entry("MESSAGE_DELETE"), entry("MESSAGE_CREATE")]);
      (
         registry.id("MESSAGE_DELETE").unwrap(),
         registry.id("MESSAGE_CREATE").unwrap(),
      )
   }

   fn queued(id: u64, event: EventId, data: &str, at: Instant) -> Queued {
      Queued {
         id,
         event,
         data: data.to_owned(),
         at,
         done: Vec::new(),
         mirrored: Vec::new(),
      }
   }

   #[test]
   fn mark_round_trips_and_leaves_real_payloads_unmarked() {
      assert_eq!(mark(7, r#"{"id":"1"}"#).as_deref(), Some(r#"{"sunbird_queued":7,"id":"1"}"#));
      assert_eq!(mark(7, " {} ").as_deref(), Some(r#"{"sunbird_queued":7}"#));
      assert_eq!(mark(7, "[]"), None);
      assert_eq!(marked(&mark(42, r#"{"id":"1"}"#).unwrap()), Some(42));
      assert_eq!(marked(&mark(42, "{}").unwrap()), Some(42));
      assert_eq!(marked(r#"{"id":"1","sunbird_queued":3}"#), None);
   }

   #[test]
   fn real_event_with_a_queued_payload_runs_normally() {
      let (delete, _) = event_ids();
      let now = Instant::now();
      let mut queue = vec![queued(1, delete, r#"{"id":"1"}"#, now)];

      let (arrival, due) = drain_queue(&mut queue, Some((delete, r#"{"id":"1"}"#)), 10, now);
      assert_eq!(arrival, Arrival::Other);
      assert_eq!(due, vec![(delete, r#"{"id":"1"}"#.to_owned())]);

      let (arrival, due) = drain_queue(&mut queue, Some((delete, r#"{"id":"1"}"#)), 10, now);
      assert_eq!(arrival, Arrival::Other);
      assert_eq!(due, Vec::new());
   }

   #[test]
   fn injected_frame_runs_once_per_store_with_its_queued_payload() {
      let (delete, create) = event_ids();
      let now = Instant::now();
      let frame = mark(2, r#"{"id":"2"}"#).unwrap();
      let mut queue = vec![
         queued(1, create, r#"{"id":"1"}"#, now),
         queued(2, delete, r#"{"id":"2"}"#, now),
      ];

      let (arrival, due) = drain_queue(&mut queue, Some((delete, &frame)), 10, now);
      assert_eq!(arrival, Arrival::Queued(r#"{"id":"2"}"#.to_owned()));
      assert_eq!(due, vec![(create, r#"{"id":"1"}"#.to_owned())]);

      let (arrival, due) = drain_queue(&mut queue, Some((delete, &frame)), 10, now);
      assert_eq!(arrival, Arrival::Spent);
      assert_eq!(due, Vec::new());

      let (arrival, _) = drain_queue(&mut queue, Some((delete, &frame)), 20, now);
      assert_eq!(arrival, Arrival::Queued(r#"{"id":"2"}"#.to_owned()));
   }

   #[test]
   fn frame_after_a_flush_or_expiry_is_spent() {
      let (delete, create) = event_ids();
      let now = Instant::now();
      let frame = mark(1, r#"{"id":"1"}"#).unwrap();
      let mut queue = vec![queued(1, delete, r#"{"id":"1"}"#, now)];

      let (arrival, due) = drain_queue(&mut queue, Some((create, r#"{"id":"9"}"#)), 10, now);
      assert_eq!(arrival, Arrival::Other);
      assert_eq!(due, vec![(delete, r#"{"id":"1"}"#.to_owned())]);

      let (arrival, _) = drain_queue(&mut queue, Some((delete, &frame)), 10, now);
      assert_eq!(arrival, Arrival::Spent);

      let (arrival, _) = drain_queue(&mut queue, Some((delete, &frame)), 20, now + QUEUE_TTL);
      assert_eq!(arrival, Arrival::Spent);
      assert!(queue.is_empty());
   }
}
