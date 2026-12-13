//! Plugin requests through Discord's own API transport.
//!
//! A plugin's request is laid out as Discord's API client lays out its own, in Discord's
//! allocator, with the extras that client sets copied from one of its requests, and handed to the
//! transport's original `send`. Discord adds `accept-encoding`, `host` and `content-length` as for
//! its own.
//!
//! The future registers its socket and timers with the Tokio runtime of the thread polling it, so
//! one Sunbird thread enters Discord's runtime as `Handle::enter` does and polls every plugin
//! request. Everything Discord hands back is dropped as Discord drops it (a response through its
//! located drop glue, the transport and redirect policy through their `Arc`s), and a build where
//! any of that isn't located refuses plugin requests rather than leak.

use std::{
   ffi::c_void,
   mem::{
      self,
      MaybeUninit,
   },
   ptr,
   slice,
   str,
   sync::{
      Arc,
      Condvar,
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         self,
         AtomicPtr,
         AtomicUsize,
         Ordering,
      },
      mpsc::{
         self,
         Receiver,
         RecvTimeoutError,
         Sender,
      },
   },
   task::{
      Context,
      Wake,
      Waker,
   },
   thread,
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::{
   discord::{
      DiscordError,
      TIMEOUT,
      api_path,
   },
   fetch::{
      LIMIT,
      Response,
   },
   traffic,
};
use phoenix_sigs::locate::tokio;
use phoenix_sigs::locate::http::{
   self,
   ERROR_AT,
   ERROR_KIND,
   RequestExtras,
   arc_inner_size,
};

use super::{
   HostDeallocFn,
   INSTALLED,
   MOST_HEADERS,
   Poll,
   RawBody,
   RawBytes,
   RawHeaderBucket,
   RawHeaderMap,
   RawMethod,
   RawPinnedFuture,
   RawVec,
   STANDARD_HEADERS,
   STANDARD_METHODS,
   StreamedPollFn,
   StreamedResult,
   body_stream,
   buckets,
   host_alloc,
   make_owned_bytes,
   header_name,
   read_headers,
};

/// One strong reference to an `Arc<dyn _>`, dropped as `Arc::drop` does with Discord's allocator.
struct ArcRef {
   inner:  usize,
   vtable: usize,
}

impl ArcRef {
   /// # Safety
   ///
   /// `inner` is a live `ArcInner` holding a value `vtable` describes.
   unsafe fn retain(inner: usize, vtable: usize) -> Option<Self> {
      if inner == 0 || !inner.is_multiple_of(8) || vtable == 0 || !vtable.is_multiple_of(8) {
         return None;
      }
      // SAFETY: an `ArcInner` opens with its strong count.
      let strong = unsafe { &*ptr::with_exposed_provenance::<AtomicUsize>(inner) };
      // A count this high is a misread, never real references.
      if strong.fetch_add(1, Ordering::Relaxed) > isize::MAX as usize / 2 {
         strong.fetch_sub(1, Ordering::Relaxed);
         return None;
      }
      Some(Self { inner, vtable })
   }

   fn share(&self) -> Option<Self> {
      // SAFETY: `self` keeps the `ArcInner` alive.
      unsafe { Self::retain(self.inner, self.vtable) }
   }

   /// The value's drop, size and alignment.
   const fn vtable(&self) -> [usize; 3] {
      // SAFETY: a `dyn` vtable opens with these three words.
      unsafe { ptr::with_exposed_provenance::<[usize; 3]>(self.vtable).read() }
   }

   /// The value, past the counts at its alignment.
   fn data(&self) -> usize {
      self.inner + 16usize.next_multiple_of(self.vtable()[2].max(1))
   }

   /// Hands this reference to Discord, which drops it with what holds it.
   const fn into_raw(self) {
      mem::forget(self);
   }
}

impl Drop for ArcRef {
   fn drop(&mut self) {
      let count = |at: usize| {
         // SAFETY: this reference keeps the `ArcInner` alive until its counts reach zero.
         unsafe { &*ptr::with_exposed_provenance::<AtomicUsize>(self.inner + at) }
      };
      if count(0).fetch_sub(1, Ordering::Release) != 1 {
         return;
      }
      atomic::fence(Ordering::Acquire);
      let [drop_fn, size, align] = self.vtable();
      if drop_fn != 0 {
         // SAFETY: the value's own drop, run once by its last strong reference.
         unsafe {
            mem::transmute::<usize, unsafe fn(*mut c_void)>(drop_fn)(
               ptr::with_exposed_provenance_mut(self.data()),
            );
         }
      }
      // The weak reference all strong ones hold together.
      if count(8).fetch_sub(1, Ordering::Release) != 1 {
         return;
      }
      atomic::fence(Ordering::Acquire);
      if let (Some(bytes), Some(dealloc)) = (arc_inner_size(size, align), host_dealloc()) {
         // SAFETY: the last reference frees the `ArcInner` as Discord allocated it.
         unsafe { dealloc(ptr::with_exposed_provenance_mut(self.inner), bytes, align.max(8)) };
      }
   }
}

/// What Discord's API client sets on a request beside the fields a plugin gives.
#[derive(Clone, Copy)]
struct Copied {
   redirect: [usize; 3],
   timeouts: [usize; 6],
   ids:      [usize; 3],
   flags:    usize,
}

/// How one session's requests leave.
struct Template {
   /// The exact `authorization` value, only ever compared.
   credential: String,
   /// `Arc<ReqwestTransport>`, swapped when Discord builds a fresh connection pool.
   transport:  ArcRef,
   /// The redirect policy's `Arc`, when it is one.
   policy:     Option<ArcRef>,
   copied:     Copied,
   /// Header names Discord marks sensitive, which HTTP/2 never indexes.
   sensitive:  Vec<String>,
}

/// One per credential, like the runtime's sessions.
const MOST_TEMPLATES: usize = 16;
/// Far above any sequence number Discord's client reaches, so none is shared with its own.
const FIRST_SEQUENCE: usize = 1 << 48;
/// How long a request sent while Discord starts waits for one of Discord's own to copy.
const STARTUP_WAIT: Duration = Duration::from_secs(15);
const MOST_IN_FLIGHT: usize = 64;

static TEMPLATES: Mutex<Vec<Template>> = Mutex::new(Vec::new());
/// Signalled when a template arrives.
static OBSERVED: Condvar = Condvar::new();
static SEQUENCE: AtomicUsize = AtomicUsize::new(FIRST_SEQUENCE);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// Set once something Discord handed back doesn't read as known, refusing plugin requests rather
/// than leak or guess.
static BROKEN: OnceLock<String> = OnceLock::new();

/// `Handle::try_current` and `context::try_set_current` return 16 and 24 bytes through the result
/// slot, which every Rust ABI also uses for this 24-byte return.
type TryCurrentFn = unsafe fn() -> Slot;
type ContextFn = unsafe fn() -> *const usize;
type TrySetCurrentFn = unsafe fn(*const [usize; 2]) -> Slot;
type ResponseDropFn = unsafe fn(*mut StreamedResult);

#[repr(C)]
struct Slot {
   words: [MaybeUninit<usize>; 3],
}

/// `Result<scheduler::Handle, TryCurrentError>`'s error tag.
const NO_RUNTIME: usize = 2;
/// `Option<SetCurrentGuard>`'s none.
const NOT_ENTERED: usize = usize::MAX;

/// How [`current_handle`] reads the calling thread's handle.
enum Current {
   Func(TryCurrentFn),
   /// [`tokio::Current::Accessor`]: the context thread-local, read as the inlined
   /// `try_current` does.
   Accessor {
      context:   ContextFn,
      borrow_at: usize,
      handle_at: usize,
   },
}

struct Runtime {
   try_current:      Current,
   try_set_current:  TrySetCurrentFn,
   extras:           RequestExtras,
   send:             super::SendFn,
   poll:             StreamedPollFn,
   /// Where `poll` stores the `u16` status.
   status:           usize,
   response_drop:    ResponseDropFn,
   transport_vtable: usize,
   layout:           http::RequestLayout,
   dealloc:          HostDeallocFn,
}

static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
/// Discord's `scheduler::Handle`, its variant and `Arc`, taken on one of its workers.
static HANDLE: OnceLock<[usize; 2]> = OnceLock::new();

fn runtime() -> Result<&'static Runtime, DiscordError> {
   let why = match (BROKEN.get(), RUNTIME.get()) {
      (Some(why), _) | (None, Some(Err(why))) => why.as_str(),
      (None, Some(Ok(runtime))) => return Ok(runtime),
      (None, None) => "Discord's HTTP transport is not hooked",
   };
   Err(DiscordError::Network {
      path:    String::new(),
      message: format!("Discord's API transport is unavailable to plugins: {why}"),
   })
}

fn host_dealloc() -> Option<HostDeallocFn> {
   RUNTIME.get()?.as_ref().ok().map(|runtime| runtime.dealloc)
}

/// Locates what plugin requests need beside the hooked transport `found`.
pub fn install(ix: &crate::located::LazyIndex<'_>, found: &http::HttpTransport) {
   let located = (|| {
      let installed = INSTALLED
         .get()
         .ok_or("Discord's HTTP transport is not hooked")?;
      let Some(Poll::Streamed { poll, status }) = installed.poll else {
         return Err("its responses are not read as streamed".to_owned());
      };
      let dealloc = installed.host_dealloc.filter(|_| {
         installed.host_alloc.is_some() || crate::gpui::alloc_or_oom_addr().is_some()
      });
      let dealloc = dealloc.ok_or("Discord's allocator is not located")?;
      let plugin = crate::located::get("http::plugin_requests", || http::plugin_requests(ix, found))?;
      // SAFETY: the located functions take and return what the types say, in Rust's ABI on every
      // desktop target.
      let (try_current, try_set_current, response_drop) = unsafe {
         (
            match plugin.context.try_current {
               tokio::Current::Func(func) => {
                  Current::Func(mem::transmute::<usize, TryCurrentFn>(func))
               },
               tokio::Current::Accessor {
                  accessor,
                  borrow_at,
                  handle_at,
               } => {
                  Current::Accessor {
                     context: mem::transmute::<usize, ContextFn>(accessor),
                     borrow_at,
                     handle_at,
                  }
               },
            },
            mem::transmute::<usize, TrySetCurrentFn>(plugin.context.try_set_current),
            mem::transmute::<usize, ResponseDropFn>(plugin.response_drop),
         )
      };
      Ok(Runtime {
         try_current,
         try_set_current,
         extras: plugin.extras,
         send: installed.send,
         poll,
         status,
         response_drop,
         transport_vtable: plugin.transport_vtable,
         layout: installed.request,
         dealloc,
      })
   })();
   if let Err(why) = &located {
      log::warn!("discord desktop: plugin requests fail: {why}");
   }
   let _ = RUNTIME.set(located);
}

/// `N` words of `req` from byte `at`.
///
/// # Safety
///
/// `req` holds `at + N * 8` bytes.
const unsafe fn words<const N: usize>(req: *const c_void, at: usize) -> [usize; N] {
   // SAFETY: forwarded from the caller.
   unsafe { req.byte_add(at).cast::<[usize; N]>().read_unaligned() }
}

/// Keeps how one of Discord's own API requests leaves, keyed by its credential, and Discord's
/// runtime handle the first time.
///
/// # Safety
///
/// `req` is the live request `send` was handed, laid out as located, and `transport` the
/// transport it was handed to.
pub unsafe fn observe(transport: *const c_void, req: *mut c_void, fields: &super::Fields<'_>) {
   let Ok(runtime) = runtime() else {
      return;
   };
   let Some(path) = api_path(&fields.url) else {
      return;
   };
   let Some(credential) = credential(&fields.headers) else {
      return;
   };
   // Telemetry leaves through the same transport with its own flags.
   if path.split('?').next() == Some("/science") {
      return;
   }
   let extras = runtime.extras;
   // SAFETY: every extra lies inside the request, as `RequestExtras::of` checked.
   let word = |at: usize| unsafe { words::<1>(req, at)[0] };
   // Requests Discord's API client builds carry a route and no label.
   if word(extras.route) == 0 || word(extras.label) != 0 {
      return;
   }
   if HANDLE.get().is_none() {
      let Some(handle) = current_handle(runtime) else {
         return;
      };
      if HANDLE.set(handle).is_err() {
         release_handle(handle);
      }
   }
   // SAFETY: as above.
   let copied = unsafe {
      Copied {
         redirect: words(req, extras.redirect),
         timeouts: words(req, extras.timeouts),
         ids:      words(req, extras.ids),
         flags:    word(extras.flags),
      }
   };
   // SAFETY: the located vtable, in Discord's image.
   let [_, _, align] = unsafe {
      ptr::with_exposed_provenance::<[usize; 3]>(runtime.transport_vtable).read()
   };
   // `send` borrows the transport out of its `Arc`, its counts before it at its alignment.
   let inner = transport
      .addr()
      .wrapping_sub(16usize.next_multiple_of(align.max(1)));
   let get = fields.method.eq_ignore_ascii_case("GET");
   let mut templates = TEMPLATES.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(kept) = templates.iter_mut().find(|kept| kept.credential == credential) {
      // SAFETY: `transport` is live for this call, in an `Arc` of the located vtable's type.
      if kept.transport.inner != inner
         && let Some(fresh) = unsafe { ArcRef::retain(inner, runtime.transport_vtable) }
      {
         kept.transport = fresh;
      }
      // A GET's timeouts and flags are the ones a plugin request takes.
      if get {
         kept.copied = Copied {
            redirect: kept.copied.redirect,
            ..copied
         };
      }
      return;
   }
   if !get {
      return;
   }
   let [tag, policy_inner, policy_vtable] = copied.redirect;
   let policy = match tag & 0xFFFF_FFFF {
      2 => {
         // SAFETY: an `Arc` policy, alive while the request holds it.
         let Some(policy) = (unsafe { ArcRef::retain(policy_inner, policy_vtable) }) else {
            return;
         };
         Some(policy)
      },
      0 | 1 | 0xFFFF_FFFF => None,
      _ => return,
   };
   // SAFETY: as above for the transport.
   let Some(transport) = (unsafe { ArcRef::retain(inner, runtime.transport_vtable) }) else {
      return;
   };
   if templates.len() >= MOST_TEMPLATES {
      templates.remove(0);
   }
   templates.push(Template {
      credential: credential.to_owned(),
      transport,
      policy,
      copied,
      // SAFETY: the request opens with its live `http::HeaderMap`.
      sensitive: unsafe { sensitive_names(&*req.cast::<RawHeaderMap>()) },
   });
   drop(templates);
   OBSERVED.notify_all();
}

fn credential(headers: &[(String, String)]) -> Option<&str> {
   headers
      .iter()
      .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
      .map(|(_, value)| value.as_str())
}

/// The names of the headers in `map` marked sensitive.
///
/// # Safety
///
/// `map` is a live `http::HeaderMap`.
unsafe fn sensitive_names(map: &RawHeaderMap) -> Vec<String> {
   // SAFETY: forwarded from the caller.
   unsafe { buckets(map) }
      .filter(|bucket| bucket.sensitive & 0xFF == 1)
      // SAFETY: a live map's bucket.
      .filter_map(|bucket| unsafe { header_name(bucket) })
      .collect()
}

/// The handle of the runtime the calling thread is in, its `Arc` cloned.
fn current_handle(runtime: &Runtime) -> Option<[usize; 2]> {
   let try_current = match runtime.try_current {
      Current::Func(func) => func,
      Current::Accessor {
         context,
         borrow_at,
         handle_at,
      } => {
         // SAFETY: the accessor takes nothing and returns this thread's context or null.
         let context = unsafe { context() };
         if context.is_null() {
            return None;
         }
         // SAFETY: the live context's `RefCell`, whose layout `set_current` was read for. Only
         // this thread touches it, and a negative count is a mutable borrow left for Discord.
         let [borrow, tag, arc] = unsafe {
            [
               context.byte_add(borrow_at).read(),
               context.byte_add(handle_at).read(),
               context.byte_add(handle_at + 8).read(),
            ]
         };
         if borrow.cast_signed() < 0 || tag == NO_RUNTIME {
            return None;
         }
         // SAFETY: the handle's live `Arc`, whose strong count leads it, cloned as `try_current`
         // clones it.
         let strong = unsafe { &*ptr::with_exposed_provenance::<AtomicUsize>(arc) };
         strong.fetch_add(1, Ordering::Relaxed);
         return Some([tag, arc]);
      },
   };
   // SAFETY: `try_current` takes nothing and writes a `Result` through the slot.
   let slot = unsafe { try_current() };
   // SAFETY: the tag is always written, and `Ok` writes the handle's `Arc` after it.
   unsafe {
      let tag = slot.words[0].assume_init();
      (tag != NO_RUNTIME).then(|| [tag, slot.words[1].assume_init()])
   }
}

/// Drops the clone of a handle's `Arc` that [`current_handle`] made.
fn release_handle([_, arc]: [usize; 2]) {
   // SAFETY: the clone `try_current` made; the thread's context keeps another, so the count never
   // reaches zero here.
   let strong = unsafe { &*ptr::with_exposed_provenance::<AtomicUsize>(arc) };
   strong.fetch_sub(1, Ordering::Release);
}

/// Sends `method url` with `headers` and `body` through Discord's API transport, as the session
/// whose credential `headers` carries.
pub fn send(
   method: &str,
   url: &str,
   headers: Vec<(String, String)>,
   body: Vec<u8>,
) -> Result<Response, DiscordError> {
   let path = api_path(url).unwrap_or(url).to_owned();
   let failed = |message: &str| {
      DiscordError::Network {
         path:    path.clone(),
         message: message.to_owned(),
      }
   };
   let runtime = runtime()?;
   // Waiting there would hold up Discord itself.
   if current_handle(runtime).map(release_handle).is_some() {
      return Err(failed("sent from one of Discord's own threads, which must never wait on it"));
   }
   let credential = credential(&headers).ok_or(DiscordError::NoSession)?;
   let request = {
      // Discord's first requests after launch show how they leave.
      let (templates, _) = OBSERVED
         .wait_timeout_while(
            TEMPLATES.lock().unwrap_or_else(PoisonError::into_inner),
            STARTUP_WAIT,
            |templates| {
               HANDLE.get().is_none() || !templates.iter().any(|kept| kept.credential == credential)
            },
         )
         .unwrap_or_else(PoisonError::into_inner);
      if HANDLE.get().is_none() {
         return Err(failed("Discord's runtime hasn't sent a request of its own yet"));
      }
      let template = templates
         .iter()
         .find(|kept| kept.credential == credential)
         .ok_or(DiscordError::NoSession)?;
      Outgoing::build(template, method, url, headers, body).map_err(|why| failed(&why))?
   };
   let _flying = IN_FLIGHT
      .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
         (count < MOST_IN_FLIGHT).then_some(count + 1)
      })
      .map(|_| InFlight)
      .map_err(|_| failed("too many plugin requests are already waiting on Discord"))?;
   let (reply, answer) = mpsc::sync_channel(1);
   worker()
      .map_err(|why| failed(&why))?
      .send(Message::Request(Box::new(Job { request, reply })))
      .map_err(|_| failed("the request thread is gone"))?;
   match answer.recv_timeout(TIMEOUT + Duration::from_secs(5)) {
      Ok(Ok(response)) => Ok(response),
      Ok(Err(Failure::Timeout)) | Err(RecvTimeoutError::Timeout) => {
         Err(DiscordError::Timeout { path })
      },
      Ok(Err(Failure::Other(message))) => Err(failed(&message)),
      Err(RecvTimeoutError::Disconnected) => Err(failed("the request thread is gone")),
   }
}

/// One of the [`MOST_IN_FLIGHT`] plugin requests, held until its caller has its answer.
struct InFlight;

impl Drop for InFlight {
   fn drop(&mut self) {
      IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
   }
}

/// A checked request. Nothing in it is Discord's but the references it holds, so dropping it
/// unsent frees all.
struct Outgoing {
   transport: ArcRef,
   policy:    Option<ArcRef>,
   copied:    Copied,
   method:    u8,
   url:       String,
   /// Under the API base, with the query.
   path:      String,
   entries:   Vec<Entry>,
   headers:   Vec<(String, String)>,
   body:      Vec<u8>,
}

impl Outgoing {
   fn build(
      template: &Template,
      method: &str,
      url: &str,
      headers: Vec<(String, String)>,
      body: Vec<u8>,
   ) -> Result<Self, String> {
      let method = STANDARD_METHODS
         .iter()
         .position(|known| known.eq_ignore_ascii_case(method))
         .and_then(|at| u8::try_from(at).ok())
         .ok_or_else(|| format!("{method} is not a method Discord's client sends"))?;
      let path = api_path(url).ok_or("not an API URL")?.to_owned();
      if body.len() > LIMIT {
         return Err(format!("the body is larger than {LIMIT} bytes"));
      }
      let headers = discord_order(headers);
      if headers.len() > MOST_HEADERS {
         return Err(format!("more than {MOST_HEADERS} headers"));
      }
      let entries = headers
         .iter()
         .map(|(name, value)| Entry::new(name, value, &template.sensitive))
         .collect::<Result<_, _>>()?;
      let lost = || "Discord's transport or redirect policy reads as freed".to_owned();
      let policy = template
         .policy
         .as_ref()
         .map(|policy| policy.share().ok_or_else(lost))
         .transpose()?;
      let mut copied = template.copied;
      copied.ids[1] = SEQUENCE.fetch_add(1, Ordering::Relaxed);
      Ok(Self {
         transport: template.transport.share().ok_or_else(lost)?,
         policy,
         copied,
         method,
         url: url.to_owned(),
         path,
         entries,
         headers,
         body,
      })
   }

   /// Lays the request out for `send` in Discord's allocator, freeing what it allocated if any
   /// allocation fails.
   fn lay_out(&mut self, runtime: &Runtime) -> Result<Vec<usize>, String> {
      let (layout, extras) = (runtime.layout, runtime.extras);
      let mut held = Allocations {
         dealloc: runtime.dealloc,
         made:    Vec::new(),
      };
      let url = held.copy(self.url.as_bytes())?;
      let route_text = route(&self.path);
      let route = held.arc_str(&route_text)?;
      let map = header_map(&self.entries, &mut held)?;
      held.made.clear();
      // The request's own reference, which Discord drops with it.
      if let Some(policy) = self.policy.take() {
         policy.into_raw();
      }
      let mut raw = vec![0_usize; layout.size.div_ceil(8)];
      let base = raw.as_mut_ptr().cast::<c_void>();
      // SAFETY: `raw` holds the request's `size` bytes and every field lies inside it, as
      // `RequestExtras::of` checked.
      unsafe {
         let words = |at: usize, values: &[usize]| {
            ptr::copy_nonoverlapping(values.as_ptr(), base.byte_add(at).cast(), values.len());
         };
         base.cast::<RawHeaderMap>().write(map);
         words(extras.redirect, &self.copied.redirect);
         let body = base.byte_add(layout.body).cast::<RawBody>();
         if self.body.is_empty() {
            (*body).tag = layout.empty_tag;
         } else {
            (*body).tag = layout.bytes_tag();
            // A copy, since the network log shows the body.
            ptr::addr_of_mut!((*body).bytes).write(make_owned_bytes(self.body.clone()));
         }
         base.byte_add(layout.url).cast::<RawVec>().write(RawVec {
            cap: self.url.len(),
            ptr: url,
            len: self.url.len(),
         });
         words(extras.timeouts, &self.copied.timeouts);
         let mut method = RawMethod { bytes: [0; 24] };
         method.bytes[0] = self.method;
         base.byte_add(layout.method).cast::<RawMethod>().write(method);
         words(extras.ids, &self.copied.ids);
         words(extras.route, &[route.addr(), route_text.len()]);
         words(extras.flags, &[self.copied.flags]);
      }
      Ok(raw)
   }
}

/// Allocations from Discord's allocator a request is laid out in, freed unless cleared.
struct Allocations {
   dealloc: HostDeallocFn,
   made:    Vec<(*mut u8, usize, usize)>,
}

impl Allocations {
   fn alloc(&mut self, size: usize, align: usize) -> Result<*mut u8, String> {
      let made = host_alloc(size, align).ok_or("Discord's allocator gave nothing")?;
      self.made.push((made, size, align));
      Ok(made)
   }

   /// `bytes` in a buffer of their length, dangling for none, as a `Vec` keeps them.
   fn copy(&mut self, bytes: &[u8]) -> Result<*mut u8, String> {
      if bytes.is_empty() {
         return Ok(ptr::without_provenance_mut(1));
      }
      let made = self.alloc(bytes.len(), 1)?;
      // SAFETY: `made` is `bytes.len()` fresh bytes.
      unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), made, bytes.len()) };
      Ok(made)
   }

   /// An `Arc<str>`'s `ArcInner`: counts of one, then `text`.
   fn arc_str(&mut self, text: &str) -> Result<*mut u8, String> {
      let inner = self.alloc((16 + text.len()).next_multiple_of(8), 8)?;
      // SAFETY: `inner` is that many fresh bytes aligned to 8.
      unsafe {
         inner.cast::<c_void>().cast::<[usize; 2]>().write([1, 1]);
         ptr::copy_nonoverlapping(text.as_ptr(), inner.add(16), text.len());
      }
      Ok(inner)
   }
}

impl Drop for Allocations {
   fn drop(&mut self) {
      for &(made, size, align) in &self.made {
         // SAFETY: allocated here at this size and alignment, never handed on.
         unsafe { (self.dealloc)(made, size, align) };
      }
   }
}

/// An `http::HeaderMap` holding `entries` in order, its buffers allocated through `held` and its
/// names and values on Sunbird's `Bytes`.
fn header_map(entries: &[Entry], held: &mut Allocations) -> Result<RawHeaderMap, String> {
   let slots = positions(&entries.iter().map(|entry| entry.hash).collect::<Vec<_>>());
   let (indices_ptr, entries_ptr) = if entries.is_empty() {
      (ptr::without_provenance(2), ptr::without_provenance(8))
   } else {
      let indices = held.alloc(slots.len() * 4, 2)?;
      let stored = held
         .alloc(entries.len() * size_of::<RawHeaderBucket>(), 8)?
         .cast::<c_void>()
         .cast::<RawHeaderBucket>();
      // SAFETY: both buffers were just allocated at these sizes.
      unsafe {
         // `Pos` is two `u16`s, so the buffer is only 2-aligned.
         ptr::copy_nonoverlapping(slots.as_ptr().cast::<u8>(), indices, slots.len() * 4);
         for (at, entry) in entries.iter().enumerate() {
            let name = match &entry.name {
               Name::Standard(index) => {
                  RawBytes {
                     vtable: ptr::null(),
                     ptr:    ptr::without_provenance(usize::from(*index)),
                     len:    0,
                     data:   AtomicPtr::new(ptr::null_mut()),
                  }
               },
               Name::Custom(text) => make_owned_bytes(text.as_bytes().to_vec()),
            };
            stored.add(at).write(RawHeaderBucket {
               tag: 0,
               links: [0; 2],
               value: make_owned_bytes(entry.value.clone()),
               sensitive: u64::from(entry.sensitive),
               name,
               hash: u64::from(entry.hash),
            });
         }
      }
      (indices.cast::<c_void>().cast::<u32>().cast_const(), stored.cast_const())
   };
   Ok(RawHeaderMap {
      danger: [0; 3],
      entries_cap: entries.len(),
      entries_ptr,
      entries_len: entries.len(),
      extra_cap: 0,
      extra_ptr: ptr::without_provenance(8),
      extra_len: 0,
      indices_ptr,
      indices_len: slots.len(),
      mask: slots.len().saturating_sub(1) as u64,
   })
}

/// `headers` in the order Discord's API client sends them, `content-type` and `cookie` last, each
/// name once with its last value, since a map built here has no extra values.
fn discord_order(headers: Vec<(String, String)>) -> Vec<(String, String)> {
   let mut ordered = Vec::<(String, String)>::with_capacity(headers.len());
   for (name, value) in headers {
      let name = name.to_ascii_lowercase();
      ordered.retain(|(kept, _)| *kept != name);
      ordered.push((name, value));
   }
   for last in ["content-type", "cookie"] {
      if let Some(at) = ordered.iter().position(|(name, _)| name == last) {
         let moved = ordered.remove(at);
         ordered.push(moved);
      }
   }
   ordered
}

/// `path`'s route as Discord's client names it, ids standing as `:id`.
fn route(path: &str) -> String {
   path
      .split(['?', '#'])
      .next()
      .unwrap_or(path)
      .split('/')
      .map(|part| {
         if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) {
            ":id"
         } else {
            part
         }
      })
      .collect::<Vec<_>>()
      .join("/")
}

/// One header as `http` keeps it.
struct Entry {
   name:      Name,
   value:     Vec<u8>,
   sensitive: bool,
   hash:      u16,
}

enum Name {
   Standard(u8),
   Custom(String),
}

impl Entry {
   fn new(name: &str, value: &str, sensitive: &[String]) -> Result<Self, String> {
      if name.is_empty() || !name.bytes().all(token_byte) {
         return Err(format!("{name:?} is not a header name"));
      }
      if !value
         .bytes()
         .all(|byte| byte == b'\t' || (byte >= 0x20 && byte != 0x7F))
      {
         return Err(format!("{name}'s value holds a control character"));
      }
      let sensitive = sensitive.iter().any(|kept| kept == name);
      let name = STANDARD_HEADERS
         .iter()
         .position(|known| *known == name)
         .and_then(|at| u8::try_from(at).ok())
         .map_or_else(|| Name::Custom(name.to_owned()), Name::Standard);
      Ok(Self {
         hash: hash(&name),
         name,
         value: value.as_bytes().to_vec(),
         sensitive,
      })
   }
}

/// A lowercase HTTP token byte, as `http` accepts in a header name.
const fn token_byte(byte: u8) -> bool {
   matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*'
      | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

/// `http`'s hash of a header name while the map is green: FNV-1a over the derived `Hash` of
/// `Repr` (its variant as an `isize`, then the standard header's as an `isize` or the custom
/// name's bytes), masked to 15 bits.
fn hash(name: &Name) -> u16 {
   let mut hash = 0xCBF2_9CE4_8422_2325_u64;
   let mut write = |bytes: &[u8]| {
      for &byte in bytes {
         hash ^= u64::from(byte);
         hash = hash.wrapping_mul(0x0100_0000_01B3);
      }
   };
   match name {
      Name::Standard(at) => {
         write(&0_i64.to_le_bytes());
         write(&i64::from(*at).to_le_bytes());
      },
      Name::Custom(text) => {
         write(&1_i64.to_le_bytes());
         write(text.as_bytes());
      },
   }
   (hash & 0x7FFF) as u16
}

/// `Pos::none()`.
const EMPTY_POS: u32 = 0xFFFF;

/// The `Pos` slots of `hashes`, inserted Robin Hood style in order as `http` inserts them: an
/// index in the low half, its hash in the high half.
fn positions(hashes: &[u16]) -> Vec<u32> {
   if hashes.is_empty() {
      return Vec::new();
   }
   let raw = (hashes.len() + hashes.len() / 3).next_power_of_two();
   let mask = raw - 1;
   let mut slots = vec![EMPTY_POS; raw];
   for (index, &hash) in (0_u32..).zip(hashes) {
      let mut carried = u32::from(hash) << 16 | index;
      let mut probe = usize::from(hash) & mask;
      let mut distance = 0;
      loop {
         let held = slots[probe];
         if held & 0xFFFF == EMPTY_POS {
            slots[probe] = carried;
            break;
         }
         let theirs = probe.wrapping_sub((held >> 16) as usize & mask) & mask;
         if theirs < distance {
            slots[probe] = carried;
            carried = held;
            distance = theirs;
         }
         distance += 1;
         probe = (probe + 1) & mask;
      }
   }
   slots
}

/// A boxed `dyn Future` of Discord's, dropped as `Box` drops one.
struct Boxed(RawPinnedFuture);

impl Drop for Boxed {
   fn drop(&mut self) {
      let boxed = self.0;
      if boxed.data.is_null() || boxed.vtable.is_null() {
         return;
      }
      // SAFETY: every `dyn` vtable opens with drop, size and align, and the box is owned here,
      // dropped once.
      unsafe {
         let [drop_fn, size, align] = boxed.vtable.cast::<[usize; 3]>().read();
         if drop_fn != 0 {
            mem::transmute::<usize, unsafe fn(*mut c_void)>(drop_fn)(boxed.data);
         }
         if size > 0
            && let Some(dealloc) = host_dealloc()
         {
            dealloc(boxed.data.cast(), size, align);
         }
      }
   }
}

/// A response `poll` handed back, dropped through Discord's own drop glue, body stream included.
struct Held {
   result: Box<MaybeUninit<StreamedResult>>,
   drop:   ResponseDropFn,
}

impl Drop for Held {
   fn drop(&mut self) {
      // SAFETY: Discord's glue for this ready `Ok` response, run once on the request thread.
      unsafe { (self.drop)(self.result.as_mut_ptr()) };
   }
}

/// Error messages far longer than any Discord builds.
const MOST_MESSAGE: usize = 1 << 20;
/// Error kinds Discord's transport tells apart, well under this.
const MOST_KIND: u8 = 64;

/// The message of the transport error at `error`, its buffer freed with `dealloc`. An error that
/// doesn't read as one is left alone.
///
/// # Safety
///
/// `error` is a live error laid out at [`ERROR_AT`], owned by the caller and never read again.
unsafe fn take_error(error: *const u8, dealloc: HostDeallocFn) -> Result<String, String> {
   // SAFETY: forwarded from the caller; the message opens the error and the kind byte follows.
   let ([cap, data, len], kind) =
      unsafe { (error.cast::<[usize; 3]>().read_unaligned(), error.add(ERROR_KIND).read()) };
   if cap > MOST_MESSAGE || len > cap || (cap > 0 && data == 0) || kind >= MOST_KIND {
      return Err(format!(
         "an error of its transport doesn't read as a message (capacity {cap}, length {len}, \
          kind {kind})"
      ));
   }
   let message = if len == 0 {
      String::new()
   } else {
      // SAFETY: a `String` holds `len` initialised bytes at `data`.
      let bytes = unsafe { slice::from_raw_parts(ptr::with_exposed_provenance::<u8>(data), len) };
      str::from_utf8(bytes)
         .map_err(|_| "an error of its transport holds a message that isn't UTF-8".to_owned())?
         .to_owned()
   };
   if cap > 0 {
      // SAFETY: the `String`'s buffer, from Discord's allocator at `cap`.
      unsafe { dealloc(ptr::with_exposed_provenance_mut(data), cap, 1) };
   }
   Ok(message)
}

const FAILED: &str = "Discord's transport failed the request";

/// A failure's text from the error at `error`, which is freed, or else plugin requests stop.
///
/// # Safety
///
/// As [`take_error`].
unsafe fn failure(error: *const u8, runtime: &Runtime) -> Failure {
   // SAFETY: forwarded from the caller.
   match unsafe { take_error(error, runtime.dealloc) } {
      Ok(message) if message.is_empty() => Failure::Other(FAILED.to_owned()),
      Ok(message) => Failure::Other(format!("{FAILED}: {message}")),
      Err(why) => {
         log::error!("discord desktop: plugin requests stop: {why}");
         let _ = BROKEN.set(why);
         Failure::Other(FAILED.to_owned())
      },
   }
}

enum Failure {
   Timeout,
   Other(String),
}

struct Job {
   request: Outgoing,
   reply:   mpsc::SyncSender<Result<Response, Failure>>,
}

enum Message {
   Request(Box<Job>),
   Wake,
}

fn worker() -> Result<&'static Sender<Message>, String> {
   static WORKER: OnceLock<Result<Sender<Message>, String>> = OnceLock::new();
   WORKER
      .get_or_init(|| {
         let (sender, receiver) = mpsc::channel();
         let wakes = sender.clone();
         thread::Builder::new()
            .name("sunbird-discord-http".to_owned())
            .spawn(move || serve(&receiver, wakes))
            .map_err(|err| err.to_string())?;
         Ok(sender)
      })
      .as_ref()
      .map_err(Clone::clone)
}

/// Wakes the request thread, which polls every request.
struct Wakes(Sender<Message>);

impl Wake for Wakes {
   fn wake(self: Arc<Self>) {
      self.wake_by_ref();
   }

   fn wake_by_ref(self: &Arc<Self>) {
      let _ = self.0.send(Message::Wake);
   }
}

enum Stage {
   Sending(Boxed),
   Reading {
      _response: Held,
      stream:    RawPinnedFuture,
      status:    u16,
      headers:   Vec<(String, String)>,
      body:      Vec<u8>,
   },
}

/// A request in flight. Everything Discord's in it drops with it, on the request thread.
struct Flight {
   stage:      Stage,
   /// Keeps the transport alive while its future runs.
   _transport: ArcRef,
   reply:      mpsc::SyncSender<Result<Response, Failure>>,
   started:    Instant,
   logged:     Option<u64>,
}

/// Enters Discord's runtime and polls every request until it answers or times out. Runs for good.
fn serve(receiver: &Receiver<Message>, sender: Sender<Message>) {
   let entered = (|| {
      let runtime = runtime().map_err(|err| err.to_string())?;
      let handle = HANDLE
         .get()
         .ok_or("no request of Discord's has run on its runtime yet")?;
      // SAFETY: `try_set_current` takes the handle by reference and clones it. Its guard is never
      // dropped, so this thread stays in Discord's runtime.
      let guard = unsafe { (runtime.try_set_current)(handle) };
      // SAFETY: the guard's first word is always written.
      (unsafe { guard.words[0].assume_init() } != NOT_ENTERED)
         .then_some(runtime)
         .ok_or_else(|| "Discord's runtime context is gone on this thread".to_owned())
   })();
   match &entered {
      Ok(_) => log::info!("discord desktop: plugin requests run on Discord's runtime"),
      Err(why) => log::error!("discord desktop: plugin requests can't run: {why}"),
   }
   let waker = Waker::from(Arc::new(Wakes(sender)));
   let mut flights = Vec::<Flight>::new();
   loop {
      let wait = flights
         .iter()
         .map(|flight| (flight.started + TIMEOUT).saturating_duration_since(Instant::now()))
         .min()
         .unwrap_or(Duration::from_secs(3600));
      match (receiver.recv_timeout(wait), &entered) {
         (Ok(Message::Request(job)), Ok(runtime)) => flights.extend(start(runtime, *job)),
         (Ok(Message::Request(job)), Err(why)) => {
            let _ = job.reply.send(Err(Failure::Other(why.clone())));
         },
         (Ok(Message::Wake) | Err(RecvTimeoutError::Timeout), _) => {},
         (Err(RecvTimeoutError::Disconnected), _) => return,
      }
      let Ok(runtime) = &entered else {
         continue;
      };
      // Polling a future that wasn't woken is allowed, and there are at most `MOST_IN_FLIGHT`.
      flights.retain_mut(|flight| {
         let answer = if flight.started.elapsed() >= TIMEOUT {
            Some(Err(Failure::Timeout))
         } else {
            advance(runtime, flight, &waker)
         };
         let Some(answer) = answer else {
            return true;
         };
         finish(flight, answer);
         false
      });
   }
}

/// Lays `job`'s request out and hands it to Discord's `send`.
fn start(runtime: &Runtime, job: Job) -> Option<Flight> {
   let Job { mut request, reply } = job;
   let mut raw = match request.lay_out(runtime) {
      Ok(raw) => raw,
      Err(why) => {
         let _ = reply.send(Err(Failure::Other(why)));
         return None;
      },
   };
   let logged = traffic::start(
      STANDARD_METHODS[usize::from(request.method)],
      &request.path,
      &request.headers,
      &request.body,
   );
   if let Some(logged) = logged {
      traffic::sent_for_plugin(logged);
   }
   // SAFETY: the original `send`, on a thread in Discord's runtime, with the transport kept alive
   // and a request in its layout that it moves out of; `raw` is never read again.
   let future = unsafe {
      (runtime.send)(
         ptr::with_exposed_provenance(request.transport.data()),
         raw.as_mut_ptr().cast(),
      )
   };
   Some(Flight {
      stage: Stage::Sending(Boxed(future)),
      _transport: request.transport,
      reply,
      started: Instant::now(),
      logged,
   })
}

/// Polls `flight` as far as it goes: its answer once there is one.
fn advance(
   runtime: &Runtime,
   flight: &mut Flight,
   waker: &Waker,
) -> Option<Result<Response, Failure>> {
   let mut cx = Context::from_waker(waker);
   let cx_ptr = (&raw mut cx).cast::<c_void>();
   loop {
      match &mut flight.stage {
         Stage::Sending(future) => {
            let mut result = Box::<StreamedResult>::new_uninit();
            // SAFETY: Discord's future, polled with our context on a thread in its runtime.
            let ready = result.write(unsafe { (runtime.poll)(future.0.data, cx_ptr) });
            match ready.tag {
               u64::MAX => return None,
               2 => {
                  // SAFETY: an `Err` keeps the error, owned here, at its place in the result.
                  let error = unsafe { ptr::from_ref(ready).cast::<u8>().add(ERROR_AT) };
                  // SAFETY: as above.
                  return Some(Err(unsafe { failure(error, runtime) }));
               },
               _ => {},
            }
            let base = ptr::from_ref(ready).cast::<c_void>();
            let stream = (ready.body_kind == 1
               && !ready.body.data.is_null()
               && !ready.body.vtable.is_null())
            .then_some(ready.body);
            // SAFETY: `locate` saw `poll` store the `u16` status there.
            let status = unsafe { base.byte_add(runtime.status).cast::<u16>().read_unaligned() };
            // SAFETY: a live map the response's located drop glue drops, only read.
            let headers =
               unsafe { read_headers(&*base.byte_add(http::STREAMED_HEADERS).cast()) };
            let response = Held {
               result,
               drop: runtime.response_drop,
            };
            if let Some(logged) = flight.logged {
               traffic::response_headers(logged, &headers);
            }
            let Some(stream) = stream else {
               return Some(Err(Failure::Other("the response's body isn't a stream".to_owned())));
            };
            flight.stage = Stage::Reading {
               _response: response,
               stream,
               status,
               headers,
               body: Vec::new(),
            };
         },
         Stage::Reading {
            stream,
            status,
            headers,
            body,
            ..
         } => {
            // SAFETY: the response's own body stream, polled in place on a thread in Discord's
            // runtime.
            match unsafe { body_stream::poll_inner(*stream, cx_ptr, body) } {
               body_stream::Next::Pending => return None,
               body_stream::Next::Chunk if body.len() > LIMIT => {
                  return Some(Err(Failure::Other(format!("larger than {LIMIT} bytes"))));
               },
               body_stream::Next::Chunk => {},
               body_stream::Next::End => {
                  return Some(Ok(Response {
                     status:  i32::from(*status),
                     headers: mem::take(headers),
                     body:    mem::take(body),
                  }));
               },
               body_stream::Next::Failed(words) => {
                  // SAFETY: the stream's error, owned here.
                  return Some(Err(unsafe { failure(words.as_ptr().cast(), runtime) }));
               },
            }
         },
      }
   }
}

/// Answers `flight`'s caller.
fn finish(flight: &Flight, answer: Result<Response, Failure>) {
   if let Some(logged) = flight.logged {
      let (status, body) = answer
         .as_ref()
         .map_or((0, &[][..]), |response| (response.status, &response.body[..]));
      traffic::finish(logged, status, body, flight.started.elapsed());
   }
   let _ = flight.reply.send(answer);
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn hashes_match_discords_own_maps() {
      // Read from 2.0.100825's request maps.
      for (text, expected) in [
         ("authorization", 0x675),
         ("x-installation-id", 0x353F),
         ("user-agent", 0x47E3),
         ("x-super-properties", 0x1A88),
         ("x-discord-timezone", 0xA5F),
         ("cookie", 0x433B),
      ] {
         assert_eq!(Entry::new(text, "v", &[]).unwrap().hash, expected, "{text}");
      }
   }

   #[test]
   fn every_entry_is_found_where_http_looks() {
      // Colliding hashes force the Robin Hood displacement.
      let hashes = [5, 5, 6, 5, 7, 0x7FFF, 0x3F, 0x1F, 4, 4, 13, 21, 29];
      let slots = positions(&hashes);
      let mask = slots.len() - 1;
      // `http`'s lookup.
      let find = |hash: u16| {
         let mut probe = usize::from(hash) & mask;
         for distance in 0.. {
            let held = slots[probe];
            let theirs = probe.wrapping_sub((held >> 16) as usize & mask) & mask;
            if held & 0xFFFF == EMPTY_POS || distance > theirs {
               return None;
            }
            if (held >> 16) as u16 == hash {
               return Some(held & 0xFFFF);
            }
            probe = (probe + 1) & mask;
         }
         None
      };
      for (index, &hash) in (0_u32..).zip(&hashes) {
         assert!(slots.iter().any(|slot| slot & 0xFFFF == index), "entry {index}");
         assert!(find(hash).is_some(), "lookup of {hash}");
      }
   }

   #[test]
   fn refuses_what_http_would() {
      assert!(Entry::new("bad name", "v", &[]).is_err());
      assert!(Entry::new("x-ok", "line\r\nbreak", &[]).is_err());
      assert!(Entry::new("cookie", "a=b", &["cookie".to_owned()]).unwrap().sensitive);
   }

   unsafe extern "C" fn test_dealloc(ptr: *mut u8, size: usize, align: usize) {
      // SAFETY: the tests allocate every message buffer as a `Vec<u8>`.
      unsafe { std::alloc::dealloc(ptr, std::alloc::Layout::from_size_align(size, align).unwrap()) };
   }

   #[test]
   fn takes_transport_errors_as_discord_lays_them_out() {
      let mut text = mem::ManuallyDrop::new(b"connection reset".to_vec());
      let error = [text.capacity(), text.as_mut_ptr().expose_provenance(), text.len(), 3];
      // SAFETY: a live error laid out as Discord's, its buffer freed here.
      let message = unsafe { take_error(error.as_ptr().cast(), test_dealloc) };
      assert_eq!(message.as_deref(), Ok("connection reset"));
      for words in [
         [0, 1, 0, 0],
         [MOST_MESSAGE + 1, 8, 1, 0],
         [4, 8, 5, 0],
         [4, 0, 1, 0],
         [4, 8, 1, usize::from(MOST_KIND)],
      ] {
         // SAFETY: an empty message owns nothing, and the rest are refused before anything is
         // followed.
         let taken = unsafe { take_error(words.as_ptr().cast(), test_dealloc) };
         assert_eq!(taken.is_ok(), words[0] == 0);
      }
      let mut bytes = mem::ManuallyDrop::new(vec![0xFF_u8, 0xFE]);
      let words = [2, bytes.as_mut_ptr().expose_provenance(), 2, 0];
      // SAFETY: a live buffer that isn't UTF-8, left alone and freed below.
      assert!(unsafe { take_error(words.as_ptr().cast(), test_dealloc) }.is_err());
      drop(mem::ManuallyDrop::into_inner(bytes));
   }

   static DROPPED: AtomicUsize = AtomicUsize::new(0);

   unsafe fn count_drop(_: *mut c_void) {
      DROPPED.fetch_add(1, Ordering::SeqCst);
   }

   #[test]
   fn arc_refs_count_as_arcs_do() {
      let vtable: [usize; 3] = [count_drop as *const () as usize, 8, 8];
      let inner = Box::new([AtomicUsize::new(1), AtomicUsize::new(1), AtomicUsize::new(7)]);
      let at = ptr::from_ref(&*inner).expose_provenance();
      let table = vtable.as_ptr().expose_provenance();
      // SAFETY: a live `ArcInner` holding a value the vtable describes.
      let first = unsafe { ArcRef::retain(at, table) }.unwrap();
      let second = first.share().unwrap();
      assert_eq!(inner[0].load(Ordering::SeqCst), 3);
      assert_eq!(second.data(), ptr::from_ref(&inner[2]).expose_provenance());
      drop((first, second));
      assert_eq!(inner[0].load(Ordering::SeqCst), 1);
      assert_eq!(DROPPED.load(Ordering::SeqCst), 0);
      // The last reference drops the value and the weak count; freeing waits on Discord's
      // allocator, absent here.
      drop(ArcRef { inner: at, vtable: table });
      assert_eq!(DROPPED.load(Ordering::SeqCst), 1);
      assert_eq!(inner[1].load(Ordering::SeqCst), 0);
   }
}
