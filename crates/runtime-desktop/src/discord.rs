//! Desktop Discord HTTP transport and request/response interception.
//!
//! Desktop Phoenix routes all Discord REST traffic through
//! `libdiscord/crates/http`'s `dyn Transport` (`ReqwestTransport::send(&self,
//! req) -> Pin<Box<dyn Future>>`). [`install`] locates `Transport::send` and
//! the `SendFuture::poll` vtable slots (build-independently via
//! [`http::http_transport`]). The API client calls `send` directly, so
//! `send` gets an inline jump to its detour with a trampoline back, and the
//! poll slots are swapped with [`Image::swap_words`].
//!
//! Captured session headers stay in memory only and `authorization` is never
//! logged or persisted. Plugin requests go out through the same transport
//! ([`outgoing`]).

use std::{
   borrow::Cow,
   ffi::c_void,
   panic::{
      self,
      AssertUnwindSafe,
   },
   ptr,
   slice,
   str,
   sync::{
      Arc,
      Once,
      OnceLock,
      atomic::{
         AtomicPtr,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   console::url_encoded,
   discord::{
      AUTHORIZE_TIMEOUT,
      Account,
      Authorization,
      DiscordError,
      Observed,
      RequestAction,
      api_path,
      log_response_headers,
      observe_request,
      run_response_hooks,
      session_request,
      take_response,
      track_response,
      watch_logged,
      watch_response,
   },
   fetch::Response,
};
use phoenix_sigs::locate::http;
use serde::Deserialize;

mod outgoing;

use crate::{
   clients,
   modal::{
      self,
      ChoiceOption,
      ModalSection,
   },
};

/// Standard HTTP/1.x `http::header::StandardHeader` names in discriminant
/// order (`0..=80`), matching `Discord.exe`'s compiled `http` crate.
const STANDARD_HEADERS: [&str; 81] = [
   "accept",
   "accept-charset",
   "accept-encoding",
   "accept-language",
   "accept-ranges",
   "access-control-allow-credentials",
   "access-control-allow-headers",
   "access-control-allow-methods",
   "access-control-allow-origin",
   "access-control-expose-headers",
   "access-control-max-age",
   "access-control-request-headers",
   "access-control-request-method",
   "age",
   "allow",
   "alt-svc",
   "authorization",
   "cache-control",
   "cache-status",
   "cdn-cache-control",
   "connection",
   "content-disposition",
   "content-encoding",
   "content-language",
   "content-length",
   "content-location",
   "content-range",
   "content-security-policy",
   "content-security-policy-report-only",
   "content-type",
   "cookie",
   "dnt",
   "date",
   "etag",
   "expect",
   "expires",
   "forwarded",
   "from",
   "host",
   "if-match",
   "if-modified-since",
   "if-none-match",
   "if-range",
   "if-unmodified-since",
   "last-modified",
   "link",
   "location",
   "max-forwards",
   "origin",
   "pragma",
   "proxy-authenticate",
   "proxy-authorization",
   "public-key-pins",
   "public-key-pins-report-only",
   "range",
   "referer",
   "referrer-policy",
   "refresh",
   "retry-after",
   "sec-websocket-accept",
   "sec-websocket-extensions",
   "sec-websocket-key",
   "sec-websocket-protocol",
   "sec-websocket-version",
   "server",
   "set-cookie",
   "strict-transport-security",
   "te",
   "trailer",
   "transfer-encoding",
   "user-agent",
   "upgrade",
   "upgrade-insecure-requests",
   "vary",
   "via",
   "warning",
   "www-authenticate",
   "x-content-type-options",
   "x-dns-prefetch-control",
   "x-frame-options",
   "x-xss-protection",
];

const STANDARD_METHODS: [&str; 10] = [
   "OPTIONS", "GET", "POST", "PUT", "DELETE", "HEAD", "TRACE", "CONNECT", "PATCH", "QUERY",
];

// ---------------------------------------------------------------------------
// ABI mirror of Desktop Phoenix's `libdiscord/crates/http` transport types
// (verified against Windows x86_64 `Discord.exe`). These are Rust layouts, so
// the same rustc and crates lay them out alike on Linux x86_64.
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct RawVec {
   pub cap: usize,
   pub ptr: *mut u8,
   pub len: usize,
}

#[repr(C)]
struct RawBytesVtable {
   clone:     unsafe extern "C" fn(&AtomicPtr<()>, *const u8, usize) -> RawBytes,
   to_vec:    unsafe extern "C" fn(*mut (), *const u8, usize) -> RawVec,
   to_mut:    unsafe extern "C" fn(*mut (), *const u8, usize) -> RawBytesMut,
   is_unique: unsafe extern "C" fn(&AtomicPtr<()>) -> bool,
   drop:      unsafe extern "C" fn(*mut (), *const u8, usize),
}

#[repr(C)]
struct RawBytes {
   vtable: *const RawBytesVtable,
   ptr:    *const u8,
   len:    usize,
   data:   AtomicPtr<()>,
}

/// `http::header::map::Bucket<HeaderValue>`.
#[repr(C)]
struct RawHeaderBucket {
   /// `Option<Links>`, 0 for a name with one value.
   tag:       u64,
   links:     [u64; 2],
   value:     RawBytes,
   /// `HeaderValue::is_sensitive` in the low byte.
   sensitive: u64,
   /// `Custom(Bytes)`, or a null vtable with the `StandardHeader` index as its pointer.
   name:      RawBytes,
   /// The `u16` hash.
   hash:      u64,
}
const _: () = assert!(size_of::<RawHeaderBucket>() == 0x68);

/// `http::HeaderMap` in the field order Discord's build uses.
#[repr(C)]
struct RawHeaderMap {
   /// `Danger`, 0 while green.
   danger:      [u64; 3],
   entries_cap: usize,
   entries_ptr: *const RawHeaderBucket,
   entries_len: usize,
   extra_cap:   usize,
   extra_ptr:   *const u8,
   extra_len:   usize,
   /// `Box<[Pos]>`, each a `u16` index then a `u16` hash.
   indices_ptr: *const u32,
   indices_len: usize,
   /// The `u16` mask.
   mask:        u64,
}

#[repr(C)]
struct RawBody {
   tag:   u64,
   bytes: RawBytes,
   _rest: [u64; 2],
}

#[repr(C)]
struct RawMethod {
   bytes: [u8; 24],
}

const _: () = assert!(
   size_of::<RawHeaderMap>() == http::HEADER_MAP_SIZE
      && size_of::<RawBody>() == http::BODY_SIZE
      && size_of::<RawVec>() == http::STRING_SIZE
      && size_of::<RawMethod>() == http::STRING_SIZE
);

/// `send`'s request, at the offsets its build keeps the fields at.
struct HostRequest<'a> {
   headers:   &'a RawHeaderMap,
   body:      &'a mut RawBody,
   url:       &'a mut RawVec,
   method:    &'a RawMethod,
   /// The body tags of no body and of `Bytes`, which builds number apart.
   empty_tag: u64,
   bytes_tag: u64,
}

impl HostRequest<'_> {
   /// # Safety
   ///
   /// `req` is a live request laid out as `layout` says, which
   /// `http::http_transport` checked has no overlapping fields.
   unsafe fn at(req: *mut c_void, layout: http::RequestLayout) -> Self {
      // SAFETY: forwarded from the caller.
      unsafe {
         Self {
            headers:   &*req.cast(),
            body:      &mut *req.byte_add(layout.body).cast(),
            url:       &mut *req.byte_add(layout.url).cast(),
            method:    &*req.byte_add(layout.method).cast(),
            empty_tag: layout.empty_tag,
            bytes_tag: layout.bytes_tag(),
         }
      }
   }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawPinnedFuture {
   data:   *mut c_void,
   vtable: *const c_void,
}

#[repr(C)]
struct BufferedResult {
   headers: [u64; 12],
   body:    RawVec,
   status:  u16,
   _pad:    [u8; 6],
}
const _: () = assert!(
   size_of::<BufferedResult>() == http::BUFFERED_RESULT_SIZE
      && size_of::<RawHeaderMap>() == size_of::<[u64; 12]>()
);

impl BufferedResult {
   const PENDING_TAG: u64 = u64::MAX - 1;
   const ERR_TAG: u64 = u64::MAX;

   const fn is_pending(&self) -> bool {
      self.headers[0] == Self::PENDING_TAG
   }

   const fn is_ok(&self) -> bool {
      self.headers[0] != Self::PENDING_TAG && self.headers[0] != Self::ERR_TAG
   }
}

/// `poll`'s result on builds that stream the body: `u64::MAX` pending, 2 an
/// error, and the response otherwise, whose status sits at the offset
/// [`http::ResponseLayout::Streamed`] gives.
#[repr(C)]
struct StreamedResult {
   tag:       u64,
   _response: [u64; 46],
   /// 1 for the boxed stream that follows.
   body_kind: u64,
   body:      RawPinnedFuture,
   _tail:     [u64; 7],
}
const _: () = assert!(
   size_of::<StreamedResult>() == http::STREAMED_RESULT_SIZE
      && std::mem::offset_of!(StreamedResult, body_kind) == http::STREAMED_BODY
);

// `send` and `poll` are Rust-ABI trait methods, declared Rust ABI here so the
// same lowering applies on Win64 and SysV: `send` returns its pointer pair
// (`Pin<Box<dyn Future>>`) in RAX:RDX, and `poll` returns its result through a
// hidden sret pointer in the first argument register.
type SendFn = unsafe fn(*const c_void, *mut c_void) -> RawPinnedFuture;
type BufferedPollFn = unsafe fn(*mut c_void, *mut c_void) -> BufferedResult;
type StreamedPollFn = unsafe fn(*mut c_void, *mut c_void) -> StreamedResult;
pub type HostAllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
pub type HostDeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

pub fn host_allocator() -> (Option<HostAllocFn>, Option<HostDeallocFn>) {
   INSTALLED
      .get()
      .map_or((None, None), |i| (i.host_alloc, i.host_dealloc))
}

/// The original `poll`, by how it returns the response.
#[derive(Clone, Copy)]
enum Poll {
   Buffered(BufferedPollFn),
   Streamed {
      poll:   StreamedPollFn,
      status: usize,
   },
}

struct Installed {
   send:         SendFn,
   request:      http::RequestLayout,
   /// `None` when `poll` is left alone, so responses never reach the plugins.
   poll:         Option<Poll>,
   host_alloc:   Option<HostAllocFn>,
   host_dealloc: Option<HostDeallocFn>,
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

// ---------------------------------------------------------------------------
// Allocator-isolated `bytes::Bytes` vtable for replaced request bodies.
// ---------------------------------------------------------------------------

static OWNED_BYTES_VTABLE: RawBytesVtable = RawBytesVtable {
   clone:     owned_bytes_clone,
   to_vec:    owned_bytes_to_vec,
   to_mut:    owned_bytes_to_mut,
   is_unique: owned_bytes_is_unique,
   drop:      owned_bytes_drop,
};

fn make_owned_bytes(data: Vec<u8>) -> RawBytes {
   let arc = Arc::new(data);
   let ptr = arc.as_ptr();
   let len = arc.len();
   let raw = Arc::into_raw(arc).cast_mut().cast::<()>();
   RawBytes {
      vtable: &raw const OWNED_BYTES_VTABLE,
      ptr,
      len,
      data: AtomicPtr::new(raw),
   }
}

unsafe extern "C" fn owned_bytes_clone(
   data: &AtomicPtr<()>,
   ptr: *const u8,
   len: usize,
) -> RawBytes {
   let raw = data.load(Ordering::Relaxed);
   if !raw.is_null() {
      // SAFETY: `raw` came from `Arc::into_raw` in `make_owned_bytes`.
      unsafe { Arc::increment_strong_count(raw.cast::<Vec<u8>>()) };
   }
   RawBytes {
      vtable: &raw const OWNED_BYTES_VTABLE,
      ptr,
      len,
      data: AtomicPtr::new(raw),
   }
}

/// `size` bytes aligned to `align` from Discord's allocator.
fn host_alloc(size: usize, align: usize) -> Option<*mut u8> {
   INSTALLED
      .get()
      .and_then(|inst| inst.host_alloc)
      // SAFETY: the host's own `__rust_alloc(size, align)`.
      .map(|alloc| unsafe { alloc(size, align) })
      .or_else(|| crate::gpui::host_alloc(size, align))
      .filter(|ptr| !ptr.is_null())
}

/// A copy of `len` bytes at `ptr` in a `Vec` from Discord's allocator, which
/// frees it.
fn host_vec(ptr: *const u8, len: usize) -> RawVec {
   let dst = (len > 0 && !ptr.is_null())
      .then(|| host_alloc(len, 1))
      .flatten();
   let Some(dst) = dst else {
      return RawVec {
         cap: 0,
         ptr: ptr::dangling_mut(),
         len: 0,
      };
   };
   // SAFETY: `ptr` is valid for `len` bytes and `dst` is freshly allocated.
   unsafe { ptr::copy_nonoverlapping(ptr, dst, len) };
   RawVec {
      cap: len,
      ptr: dst,
      len,
   }
}

unsafe extern "C" fn owned_bytes_to_vec(data: *mut (), ptr: *const u8, len: usize) -> RawVec {
   let out = host_vec(ptr, len);
   // SAFETY: `to_vec` consumes the `Bytes` instance.
   unsafe { owned_bytes_drop(data, ptr, len) };
   out
}

/// `bytes::BytesMut`, which `into_mut` returns.
#[repr(C)]
struct RawBytesMut {
   ptr:  *mut u8,
   len:  usize,
   cap:  usize,
   data: usize,
}

/// `BytesMut::from(Vec<u8>)`: a `KIND_VEC` buffer that remembers its
/// capacity's order of magnitude, as `bytes` 1.x encodes it.
unsafe extern "C" fn owned_bytes_to_mut(data: *mut (), ptr: *const u8, len: usize) -> RawBytesMut {
   const KIND_VEC: usize = 1;
   const ORIGINAL_CAPACITY_OFFSET: usize = 2;
   let vec = host_vec(ptr, len);
   // SAFETY: `into_mut` consumes the `Bytes` instance.
   unsafe { owned_bytes_drop(data, ptr, len) };
   let repr = (vec.cap >> 10).bit_width().min(7) as usize;
   RawBytesMut {
      ptr:  vec.ptr,
      len:  vec.len,
      cap:  vec.cap,
      data: repr << ORIGINAL_CAPACITY_OFFSET | KIND_VEC,
   }
}

const unsafe extern "C" fn owned_bytes_is_unique(_data: &AtomicPtr<()>) -> bool {
   false
}

unsafe extern "C" fn owned_bytes_drop(data: *mut (), _ptr: *const u8, _len: usize) {
   if !data.is_null() {
      // SAFETY: matches the `Arc::into_raw` / `increment_strong_count` pair.
      drop(unsafe { Arc::from_raw(data.cast::<Vec<u8>>()) });
   }
}

// ---------------------------------------------------------------------------
// Vtable installation & detours
// ---------------------------------------------------------------------------

/// Whether [`install`] hooked Discord's HTTP send.
pub fn hooked() -> bool {
   INSTALLED.get().is_some()
}

/// Locates Desktop Phoenix's `ReqwestTransport` and `SendFuture` vtable slots
/// and installs request/response interception.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = crate::located::get("http::http_transport", || http::http_transport(ix));
   let mut found = match found {
      Ok(found) => found,
      Err(err) => {
         log::warn!("discord desktop: HTTP transport: {err}");
         return;
      },
   };
   if !crate::X86_CODE
      && found.host_alloc.is_none()
      && let Some(alloc_or_oom) = crate::gpui::alloc_or_oom_addr()
   {
      match crate::located::get("http::host_allocator", || {
         http::host_allocator(ix, alloc_or_oom)
      }) {
         Ok((alloc, dealloc)) => {
            found.host_alloc = Some(alloc);
            found.host_dealloc = Some(dealloc);
         },
         Err(err) => log::warn!("discord desktop: {err}, response bodies can't grow"),
      }
   }
   // Discord's API client calls `send` directly rather than through the
   // vtable, so `send` is hooked in place and the detour calls the trampoline.
   // It opens with the same register saves and `sub rsp` as a render frame.
   // SAFETY: runs from `prepare` before Discord's own code, and `send_detour`
   // matches `send`'s Rust ABI.
   let trampoline =
      match unsafe { image.hook_entry(found.send_fn, send_detour as *const () as usize) } {
         Ok(trampoline) => trampoline,
         Err(err) => {
            log::warn!("discord desktop: HTTP send not hooked: {err}");
            return;
         },
      };
   // SAFETY: `http::http_transport` verified every target against
   // `.pdata`, and the trampoline replays `send`'s prologue.
   let poll = match found.response {
      // SAFETY: `poll_fn` returns the result `layout` describes.
      Ok(http::ResponseLayout::Buffered) => {
         Some(Poll::Buffered(unsafe {
            std::mem::transmute::<usize, BufferedPollFn>(found.poll_fn)
         }))
      },
      // SAFETY: as above.
      Ok(http::ResponseLayout::Streamed { status }) => {
         Some(Poll::Streamed {
            poll: unsafe { std::mem::transmute::<usize, StreamedPollFn>(found.poll_fn) },
            status,
         })
      },
      Err(ref err) => {
         log::warn!("discord desktop: responses are left alone: {err}");
         None
      },
   };
   let installed = Installed {
      send: unsafe { std::mem::transmute::<usize, SendFn>(trampoline) },
      request: found.request,
      poll,
      host_alloc: found
         .host_alloc
         .map(|addr| unsafe { std::mem::transmute::<usize, HostAllocFn>(addr) }),
      host_dealloc: found
         .host_dealloc
         .map(|addr| unsafe { std::mem::transmute::<usize, HostDeallocFn>(addr) }),
   };
   if INSTALLED.set(installed).is_err() {
      return;
   }
   outgoing::install(ix, &found);
   let detour = match poll {
      None => return,
      Some(Poll::Buffered(_)) => buffered_poll_detour as *const () as usize,
      Some(Poll::Streamed { .. }) => streamed_poll_detour as *const () as usize,
   };

   let polls = found
      .poll_slots
      .iter()
      .map(|&slot| (slot, detour))
      .collect::<Vec<_>>();
   // SAFETY: every poll slot is an aligned `.rdata` vtable entry pointing to
   // `poll_fn`, and the detour matches its Rust ABI and result.
   match unsafe { image.swap_words(&polls) } {
      Ok(_) => {
         log::info!(
            "discord desktop: hooked HTTP send and {} poll vtable slots",
            found.poll_slots.len(),
         );
      },
      Err(err) => log::error!("discord desktop: failed to hook HTTP transport: {err}"),
   }
}

/// # Safety
///
/// Reads a live `RawVec` (Rust `String`) owned by the host.
unsafe fn read_str<'a>(raw: &RawVec) -> Option<&'a str> {
   if raw.len == 0 {
      return Some("");
   }
   if raw.ptr.is_null() {
      return None;
   }
   // SAFETY: host guarantees valid UTF-8 `String` bytes.
   str::from_utf8(unsafe { slice::from_raw_parts(raw.ptr, raw.len) }).ok()
}

/// # Safety
///
/// Reads a live `RawBytes` owned by the host.
const unsafe fn read_bytes<'a>(raw: &RawBytes) -> &'a [u8] {
   if raw.len == 0 || raw.ptr.is_null() {
      return &[];
   }
   // SAFETY: host guarantees `raw.ptr` is valid for `raw.len` bytes.
   unsafe { slice::from_raw_parts(raw.ptr, raw.len) }
}

/// # Safety
///
/// Reads a live `http::Method` owned by the host.
unsafe fn read_method(raw: &RawMethod) -> Cow<'static, str> {
   let tag = raw.bytes[0];
   if let Some(&name) = STANDARD_METHODS.get(usize::from(tag)) {
      return Cow::Borrowed(name);
   }
   if tag == 10 {
      let len = usize::from(raw.bytes[16]).min(15);
      return Cow::Owned(String::from_utf8_lossy(&raw.bytes[1..=len]).into_owned());
   }
   if tag == 11 {
      let ptr = usize::from_le_bytes(raw.bytes[8..16].try_into().unwrap_or([0; 8])) as *const u8;
      let len = usize::from_le_bytes(raw.bytes[16..24].try_into().unwrap_or([0; 8]));
      if !ptr.is_null() && len <= 64 {
         // SAFETY: `ExtensionAllocated` stores a valid UTF-8 `Box<str>`.
         let bytes = unsafe { slice::from_raw_parts(ptr, len) };
         return Cow::Owned(String::from_utf8_lossy(bytes).into_owned());
      }
   }
   Cow::Borrowed("GET")
}

/// Far above any real request's or response's header count.
const MOST_HEADERS: usize = 256;

/// The live buckets of `map`, none past [`MOST_HEADERS`].
///
/// # Safety
///
/// `map` is a live `http::HeaderMap`.
unsafe fn buckets(map: &RawHeaderMap) -> impl Iterator<Item = &RawHeaderBucket> {
   let all = if map.entries_ptr.is_null() || map.entries_len > MOST_HEADERS {
      &[][..]
   } else {
      // SAFETY: `entries_ptr` holds `entries_len` initialized `RawHeaderBucket`s.
      unsafe { slice::from_raw_parts(map.entries_ptr, map.entries_len) }
   };
   // `Option<Links>` stores its discriminant in the low byte; upper bytes may
   // be padding.
   all.iter().filter(|bucket| bucket.tag & 0xFF != 2)
}

/// # Safety
///
/// Reads header `(name, value)` pairs from the host's `http::HeaderMap`.
unsafe fn read_headers(map: &RawHeaderMap) -> Vec<(String, String)> {
   let mut out = Vec::new();
   // SAFETY: forwarded from the caller.
   for bucket in unsafe { buckets(map) } {
      // SAFETY: forwarded from the caller.
      let Some(name) = (unsafe { header_name(bucket) }) else {
         continue;
      };
      // SAFETY: `bucket.value` is a live `HeaderValue` starting with `Bytes`.
      let val_bytes = unsafe { read_bytes(&bucket.value) };
      if let Ok(value) = str::from_utf8(val_bytes) {
         out.push((name, value.to_owned()));
      }
   }
   out
}

/// A bucket's name: a `StandardHeader` index after a null vtable, else `Custom(Bytes)`.
///
/// # Safety
///
/// `bucket` is in a live `http::HeaderMap`.
unsafe fn header_name(bucket: &RawHeaderBucket) -> Option<String> {
   if bucket.name.vtable.is_null() {
      return STANDARD_HEADERS
         .get((bucket.name.ptr as usize) & 0xFF)
         .map(|&name| name.to_owned());
   }
   // SAFETY: a custom name is a live `Bytes`.
   str::from_utf8(unsafe { read_bytes(&bucket.name) })
      .ok()
      .map(str::to_owned)
}

/// The request fields the hooks read.
struct Fields<'a> {
   method:  String,
   url:     String,
   headers: Vec<(String, String)>,
   body:    &'a [u8],
}

/// # Safety
///
/// `req` is a live request laid out as `layout` says.
unsafe fn fields<'a>(req: *mut c_void, layout: http::RequestLayout) -> Fields<'a> {
   // SAFETY: forwarded from the caller.
   let req = unsafe { HostRequest::at(req, layout) };
   Fields {
      // SAFETY: reading live fields of `req`.
      url:     unsafe { read_str(req.url) }.unwrap_or_default().to_owned(),
      method:  unsafe { read_method(req.method) }.into_owned(),
      headers: unsafe { read_headers(req.headers) },
      body:    if req.body.tag == req.bytes_tag {
         // SAFETY: the bytes tag is `Body::Bytes(RawBytes)`.
         unsafe { read_bytes(&req.body.bytes) }
      } else {
         &[]
      },
   }
}

unsafe fn send_detour(self_ptr: *const c_void, req: *mut c_void) -> RawPinnedFuture {
   let installed = INSTALLED
      .get()
      .expect("send_detour only runs after INSTALLED is set");
   let observed = if req.is_null() {
      None
   } else {
      panic::catch_unwind(AssertUnwindSafe(|| {
         // SAFETY: `req` is a live owned `TransportRequest` passed by
         // `libdiscord_http`, laid out as the locator found.
         let fields = unsafe { fields(req, installed.request) };
         // SAFETY: as above, and `self_ptr` is the transport sending it.
         unsafe { outgoing::observe(self_ptr, req, &fields) };
         observe(&fields.method, &fields.url, &fields.headers, fields.body)
      }))
      .inspect_err(|_| log::error!("discord desktop: send_detour panicked"))
      .ok()
   };
   let action = match observed {
      None => RequestAction::Pass,
      // SAFETY: `req` is the live request `send` was handed to own.
      Some((Observed::Now(action), sent)) => with_sent(action, sent),
      Some((Observed::Later(later), sent)) => {
         match unsafe { deferred::wrap(self_ptr, req, later, sent) } {
            Ok(future) => return future,
            Err(sent) => with_sent(RequestAction::Pass, sent),
         }
      },
   };
   // SAFETY: as above.
   unsafe { finish(self_ptr, req, action) }
}

/// Applies the hooks' `action` to `req` and hands it to Discord's `send`.
///
/// # Safety
///
/// `req` is null or a live request `send` may own, which this consumes.
unsafe fn finish(
   self_ptr: *const c_void,
   req: *mut c_void,
   action: RequestAction,
) -> RawPinnedFuture {
   let installed = INSTALLED
      .get()
      .expect("send_detour only runs after INSTALLED is set");
   let mut watched = None;
   if !req.is_null()
      && panic::catch_unwind(AssertUnwindSafe(|| {
         // SAFETY: forwarded from the caller.
         let mut req_ref = unsafe { HostRequest::at(req, installed.request) };
         match action {
            RequestAction::Pass => {},
            RequestAction::Drop => {
               if !fail_message(&mut req_ref) {
                  // Zeroing `url.len` keeps the host's `String`
                  // capacity/pointer intact so `Url::parse("")` fails cleanly
                  // with zero network I/O and the host drops every owned field
                  // with its own allocator.
                  req_ref.url.len = 0;
               }
               return;
            },
            RequestAction::Respond { status, body } => {
               if !redirect_to_synthetic(&mut req_ref, status, body) {
                  log::error!("discord onRequest: no local listener, dropping the request");
                  if !fail_message(&mut req_ref) {
                     req_ref.url.len = 0;
                  }
               }
               return;
            },
            RequestAction::Replace(new_body) => {
               if req_ref.body.tag == req_ref.bytes_tag && !req_ref.body.bytes.vtable.is_null() {
                  let old_vtable = req_ref.body.bytes.vtable;
                  let old_ptr = req_ref.body.bytes.ptr;
                  let old_len = req_ref.body.bytes.len;
                  let old_data = req_ref.body.bytes.data.load(Ordering::Relaxed);
                  // SAFETY: drops the old `Bytes` via its own vtable.
                  unsafe { ((*old_vtable).drop)(old_data, old_ptr, old_len) };
                  req_ref.body.bytes = make_owned_bytes(new_body);
               } else if req_ref.body.tag == req_ref.empty_tag {
                  req_ref.body.tag = req_ref.bytes_tag;
                  req_ref.body.bytes = make_owned_bytes(new_body);
               }
            },
         }
         if installed.poll.is_some() {
            watched = if phoenix_runtime::remote::listening() {
               // SAFETY: the body is the original or the one a hook just put
               // in its place.
               let sent = unsafe { fields(req, installed.request) };
               watch_logged(
                  &sent.method,
                  &sent.url,
                  &sent.headers,
                  sent.body,
                  watch_response(&sent.method, &sent.url),
               )
            } else {
               // With no network log nothing reads the headers or the body,
               // so they are not copied out.
               // SAFETY: reading live fields of `req`.
               let (method, url) = unsafe { (read_method(req_ref.method), read_str(req_ref.url)) };
               watch_response(&method, url.unwrap_or_default())
            };
         }
      }))
      .is_err()
   {
      log::error!("discord desktop: send_detour panicked");
   }

   // SAFETY: forward directly to the original `ReqwestTransport::send`.
   let future = unsafe { (installed.send)(self_ptr, req) };

   if let Some(in_flight) = watched
      && !future.data.is_null()
   {
      track_response(future.data.addr() as u64, in_flight);
   }

   future
}

/// A request held back until its `onRequest` promises settle: a `dyn Future`
/// that is pending until then, and then polls the future Discord's own `send`
/// makes from the request as the hooks left it.
mod deferred {
   use std::{
      ffi::c_void,
      ptr,
      task::Context,
   };

   use phoenix_runtime::discord::{
      Later,
      RequestAction,
   };

   use super::{
      BufferedPollFn,
      BufferedResult,
      INSTALLED,
      Poll,
      RawPinnedFuture,
      RawVec,
      StreamedPollFn,
      StreamedResult,
      finish,
      with_sent,
   };

   /// A `dyn Future` vtable, whose methods are Rust ABI like `send`.
   #[repr(C)]
   struct Vtable<P> {
      drop:  unsafe fn(*mut c_void),
      size:  usize,
      align: usize,
      poll:  P,
   }

   struct Deferred {
      transport: *const c_void,
      /// The request, moved out of `send`'s argument.
      request:   Vec<u64>,
      later:     Option<Later>,
      /// `phoenix.messages.onSend`'s body, which the hooks started from.
      sent:      Option<Vec<u8>>,
      inner:     Option<RawPinnedFuture>,
   }

   // Size 0 keeps Discord from freeing the box with its allocator, `drop`
   // frees it with ours.
   static BUFFERED: Vtable<BufferedPollFn> = Vtable {
      drop,
      size: 0,
      align: 1,
      poll: poll_buffered,
   };
   static STREAMED: Vtable<StreamedPollFn> = Vtable {
      drop,
      size: 0,
      align: 1,
      poll: poll_streamed,
   };

   /// Moves `req` into a future that waits for `later`, or hands `sent`
   /// back when responses aren't hooked, since a pending result needs their
   /// layout.
   ///
   /// # Safety
   ///
   /// `req` is the live request `send` was handed to own.
   pub unsafe fn wrap(
      transport: *const c_void,
      req: *mut c_void,
      later: Later,
      sent: Option<Vec<u8>>,
   ) -> Result<RawPinnedFuture, Option<Vec<u8>>> {
      let Some(installed) = INSTALLED.get() else {
         return Err(sent);
      };
      let vtable: *const c_void = match installed.poll {
         Some(Poll::Buffered(_)) => (&raw const BUFFERED).cast(),
         Some(Poll::Streamed { .. }) => (&raw const STREAMED).cast(),
         None => {
            log::warn!("onRequest: responses aren't hooked, so a hook that waits is skipped");
            return Err(sent);
         },
      };
      let size = installed.request.size;
      let mut request = vec![0_u64; size.div_ceil(8)];
      // SAFETY: `req` holds `size` bytes of request, which `send` would have
      // moved out of; copying them moves the request here.
      unsafe { ptr::copy_nonoverlapping(req.cast::<u8>(), request.as_mut_ptr().cast(), size) };
      let deferred = Box::new(Deferred {
         transport,
         request,
         later: Some(later),
         sent,
         inner: None,
      });
      Ok(RawPinnedFuture {
         data: Box::into_raw(deferred).cast(),
         vtable,
      })
   }

   /// Discord's own future once the hooks decided, else `None`, and `cx`'s
   /// waker wakes this when they do.
   unsafe fn ready(this: *mut c_void, cx: *mut c_void) -> Option<RawPinnedFuture> {
      // SAFETY: Discord polls the box `wrap` made.
      let deferred = unsafe { &mut *this.cast::<Deferred>() };
      if let Some(inner) = deferred.inner {
         return Some(inner);
      }
      // SAFETY: `poll` gets Discord's `&mut Context`. Discord's std declares
      // `Context` and `Waker` as ours does, so they're laid out alike.
      let waker = unsafe { &*cx.cast::<Context<'_>>() }.waker();
      let action = with_sent(deferred.later.as_ref()?.poll(waker)?, deferred.sent.take());
      deferred.later = None;
      let req = deferred.request.as_mut_ptr().cast();
      // SAFETY: `req` is the request `wrap` moved here, sent once.
      let inner = unsafe { finish(deferred.transport, req, action) };
      deferred.inner = Some(inner);
      Some(inner)
   }

   /// The `poll` in Discord's future's vtable, which may be the detour.
   const unsafe fn inner_poll<P: Copy>(inner: RawPinnedFuture) -> P {
      // SAFETY: `inner` is a `SendFuture`, whose vtable has this layout.
      unsafe { (*inner.vtable.cast::<Vtable<P>>()).poll }
   }

   const fn pending_buffered() -> BufferedResult {
      let mut headers = [0; 12];
      headers[0] = BufferedResult::PENDING_TAG;
      BufferedResult {
         headers,
         body: RawVec {
            cap: 0,
            ptr: ptr::null_mut(),
            len: 0,
         },
         status: 0,
         _pad: [0; 6],
      }
   }

   const fn pending_streamed() -> StreamedResult {
      StreamedResult {
         tag:       u64::MAX,
         _response: [0; 46],
         body_kind: 0,
         body:      RawPinnedFuture {
            data:   ptr::null_mut(),
            vtable: ptr::null(),
         },
         _tail:     [0; 7],
      }
   }

   unsafe fn poll_buffered(this: *mut c_void, cx: *mut c_void) -> BufferedResult {
      // SAFETY: forwarded from Discord's poll.
      unsafe { ready(this, cx) }.map_or_else(pending_buffered, |inner| {
         // SAFETY: Discord's future is polled with Discord's context.
         unsafe { inner_poll::<BufferedPollFn>(inner)(inner.data, cx) }
      })
   }

   unsafe fn poll_streamed(this: *mut c_void, cx: *mut c_void) -> StreamedResult {
      // SAFETY: forwarded from Discord's poll.
      unsafe { ready(this, cx) }.map_or_else(pending_streamed, |inner| {
         // SAFETY: Discord's future is polled with Discord's context.
         unsafe { inner_poll::<StreamedPollFn>(inner)(inner.data, cx) }
      })
   }

   unsafe fn drop(this: *mut c_void) {
      // SAFETY: `this` is the box `wrap` leaked, dropped once.
      let mut deferred = unsafe { Box::from_raw(this.cast::<Deferred>()) };
      let inner = deferred.inner.take().unwrap_or_else(|| {
         // Dropped before the hooks decided: the request still goes through
         // `send`, with no URL, so Discord's own code frees its fields.
         deferred.later = None;
         let req = deferred.request.as_mut_ptr().cast();
         // SAFETY: `req` is the request `wrap` moved here, never sent.
         unsafe { finish(deferred.transport, req, RequestAction::Drop) }
      });
      if inner.data.is_null() {
         return;
      }
      // SAFETY: every `dyn` vtable opens with drop, size and align.
      let vtable = unsafe { &*inner.vtable.cast::<Vtable<BufferedPollFn>>() };
      // SAFETY: drops Discord's future in place, once.
      unsafe { (vtable.drop)(inner.data) };
      if vtable.size > 0
         && let Some(dealloc) = INSTALLED.get().and_then(|inst| inst.host_dealloc)
      {
         // SAFETY: Discord boxed the future with its own allocator at this
         // size and alignment.
         unsafe { dealloc(inner.data.cast(), vtable.size, vtable.align) };
      }
   }
}

unsafe fn buffered_poll_detour(future: *mut c_void, cx: *mut c_void) -> BufferedResult {
   let installed = INSTALLED
      .get()
      .expect("poll detours only run after INSTALLED is set");
   let Some(Poll::Buffered(poll)) = installed.poll else {
      unreachable!("the buffered detour is only swapped in for a buffered poll");
   };
   // SAFETY: forward to original `SendFuture::poll`.
   let mut result = unsafe { poll(future, cx) };

   if result.is_pending() {
      return result;
   }

   if let Some(in_flight) = take_response(future.addr() as u64)
      && result.is_ok()
      && panic::catch_unwind(AssertUnwindSafe(|| {
         let old_body = if result.body.len == 0 || result.body.ptr.is_null() {
            Vec::new()
         } else {
            // SAFETY: `Poll::Ready(Ok(resp)).body` is a live `Vec<u8>`.
            unsafe { slice::from_raw_parts(result.body.ptr, result.body.len) }.to_vec()
         };
         let orig_len = old_body.len();
         log_response_headers(&in_flight, || {
            // SAFETY: an `Ok` buffered result opens with the response's
            // `http::HeaderMap`, the request's type and size.
            unsafe { read_headers(&*result.headers.as_ptr().cast::<RawHeaderMap>()) }
         });
         let (new_status, new_body) =
            run_response_hooks(in_flight, i32::from(result.status), old_body);
         if let Ok(status) = u16::try_from(new_status) {
            result.status = status;
         }
         // SAFETY: `result.body` is owned by the Ready response being returned.
         unsafe {
            replace_host_vec(&mut result.body, orig_len, &new_body, installed);
         }
      }))
      .is_err()
   {
      log::error!("discord desktop: poll_detour panicked");
   }

   result
}

unsafe fn streamed_poll_detour(future: *mut c_void, cx: *mut c_void) -> StreamedResult {
   const PENDING: u64 = u64::MAX;
   const ERR: u64 = 2;
   const STREAM_BODY: u64 = 1;

   let installed = INSTALLED
      .get()
      .expect("poll detours only run after INSTALLED is set");
   let Some(Poll::Streamed { poll, status }) = installed.poll else {
      unreachable!("the streamed detour is only swapped in for a streamed poll");
   };
   // SAFETY: forward to original `SendFuture::poll`.
   let mut result = unsafe { poll(future, cx) };
   if result.tag == PENDING {
      return result;
   }
   let Some(in_flight) = take_response(future.addr() as u64).filter(|_| result.tag != ERR) else {
      return result;
   };
   // SAFETY: `locate` saw `poll` store the `u16` status at `status`, inside the
   // result.
   let status = i32::from(unsafe { ptr::from_ref(&result).byte_add(status).cast::<u16>().read() });
   if result.body_kind == STREAM_BODY && !result.body.vtable.is_null() {
      result.body = body_stream::wrap(result.body, in_flight, status);
   } else if panic::catch_unwind(AssertUnwindSafe(|| {
      run_response_hooks(in_flight, status, Vec::new())
   }))
   .is_err()
   {
      log::error!("discord desktop: streamed_poll_detour panicked");
   }
   result
}

/// A response body stream that collects Discord's chunks, runs the response
/// hooks on the whole body when it ends, and yields that as one chunk. The
/// status is already Discord's by then, so hooks change only the body.
mod body_stream {
   use std::{
      ffi::c_void,
      mem,
      panic::{
         self,
         AssertUnwindSafe,
      },
      ptr,
      slice,
      sync::atomic::{
         AtomicPtr,
         Ordering,
      },
   };

   use phoenix_runtime::discord::{
      InFlight,
      run_response_hooks,
   };

   use crate::discord::{
      INSTALLED,
      RawBytes,
      RawPinnedFuture,
      make_owned_bytes,
   };

   /// `Poll<Option<Result<Bytes, Error>>>`.
   #[repr(C)]
   struct Item {
      tag:   u64,
      bytes: RawBytes,
   }
   const CHUNK: u64 = 0;
   const END: u64 = 2;
   const PENDING: u64 = u64::MAX;

   /// A `dyn Stream` vtable, whose methods are Rust ABI like `poll`.
   #[repr(C)]
   struct Vtable {
      drop:      unsafe fn(*mut c_void),
      size:      usize,
      align:     usize,
      poll_next: unsafe fn(*mut c_void, *mut c_void) -> Item,
      size_hint: unsafe fn(*const c_void) -> (usize, Option<usize>),
   }

   struct Wrapped {
      inner:     RawPinnedFuture,
      body:      Vec<u8>,
      in_flight: Option<InFlight>,
      status:    i32,
      done:      bool,
   }

   // Size 0 keeps Discord from freeing the box with its allocator, `drop`
   // frees it with ours.
   static VTABLE: Vtable = Vtable {
      drop,
      size: 0,
      align: 1,
      poll_next,
      size_hint,
   };

   pub fn wrap(inner: RawPinnedFuture, in_flight: InFlight, status: i32) -> RawPinnedFuture {
      let wrapped = Box::new(Wrapped {
         inner,
         body: Vec::new(),
         in_flight: Some(in_flight),
         status,
         done: false,
      });
      RawPinnedFuture {
         data:   Box::into_raw(wrapped).cast(),
         vtable: (&raw const VTABLE).cast(),
      }
   }

   const fn inner_vtable(wrapped: &Wrapped) -> &'static Vtable {
      // SAFETY: `inner` is Discord's own body stream, whose vtable has this
      // layout.
      unsafe { &*wrapped.inner.vtable.cast::<Vtable>() }
   }

   /// Appends a chunk's bytes to `into` and drops the chunk.
   fn take_chunk(item: &Item, into: &mut Vec<u8>) {
      let bytes = &item.bytes;
      if bytes.len > 0 && !bytes.ptr.is_null() {
         // SAFETY: a chunk's `Bytes` holds `len` bytes at `ptr`.
         into.extend_from_slice(unsafe { slice::from_raw_parts(bytes.ptr, bytes.len) });
      }
      // SAFETY: the chunk is ours to drop, once, through its own vtable.
      unsafe { ((*bytes.vtable).drop)(bytes.data.load(Ordering::Relaxed), bytes.ptr, bytes.len) };
   }

   const fn end() -> Item {
      Item {
         tag:   END,
         bytes: RawBytes {
            vtable: ptr::null(),
            ptr:    ptr::null(),
            len:    0,
            data:   AtomicPtr::new(ptr::null_mut()),
         },
      }
   }

   unsafe fn poll_next(this: *mut c_void, cx: *mut c_void) -> Item {
      // SAFETY: Discord polls the box `wrap` made.
      let wrapped = unsafe { &mut *this.cast::<Wrapped>() };
      if wrapped.done {
         return end();
      }
      loop {
         // SAFETY: the inner stream is polled with Discord's own context.
         let item = unsafe { (inner_vtable(wrapped).poll_next)(wrapped.inner.data, cx) };
         match item.tag {
            CHUNK => take_chunk(&item, &mut wrapped.body),
            END => {
               wrapped.done = true;
               let original = mem::take(&mut wrapped.body);
               let status = wrapped.status;
               let hooked = wrapped.in_flight.take().and_then(|in_flight| {
                  let body = original.clone();
                  panic::catch_unwind(AssertUnwindSafe(|| {
                     run_response_hooks(in_flight, status, body).1
                  }))
                  .ok()
               });
               let body = hooked.unwrap_or(original);
               if body.is_empty() {
                  return item;
               }
               return Item {
                  tag:   CHUNK,
                  bytes: make_owned_bytes(body),
               };
            },
            PENDING => return item,
            _ => {
               wrapped.done = true;
               return item;
            },
         }
      }
   }

   const unsafe fn size_hint(_this: *const c_void) -> (usize, Option<usize>) {
      (0, None)
   }

   pub enum Next {
      Pending,
      Chunk,
      End,
      /// The stream's error, the four words its item held, for the caller to drop.
      Failed([usize; 4]),
   }

   /// Polls Discord's body `stream` once, appending a chunk to `body`.
   ///
   /// # Safety
   ///
   /// `stream` is a live boxed `dyn Stream` of Discord's body chunks, polled with `cx` on a
   /// thread in Discord's runtime.
   pub unsafe fn poll_inner(stream: RawPinnedFuture, cx: *mut c_void, body: &mut Vec<u8>) -> Next {
      // SAFETY: Discord's own body stream, whose vtable has this layout.
      let vtable = unsafe { &*stream.vtable.cast::<Vtable>() };
      // SAFETY: forwarded from the caller.
      let item = unsafe { (vtable.poll_next)(stream.data, cx) };
      match item.tag {
         CHUNK => {
            take_chunk(&item, body);
            Next::Chunk
         },
         END => Next::End,
         PENDING => Next::Pending,
         // SAFETY: an error item keeps its error where a chunk keeps its `Bytes`.
         _ => Next::Failed(unsafe { ptr::from_ref(&item.bytes).cast::<[usize; 4]>().read() }),
      }
   }

   unsafe fn drop(this: *mut c_void) {
      // SAFETY: `this` is the box `wrap` leaked, dropped once.
      let mut wrapped = unsafe { Box::from_raw(this.cast::<Wrapped>()) };
      // Discord drops bodies it never reads, like a DELETE's 204, so the hooks
      // still see the response, with what arrived of its body.
      if let Some(in_flight) = wrapped.in_flight.take() {
         let (status, body) = (wrapped.status, mem::take(&mut wrapped.body));
         let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            run_response_hooks(in_flight, status, body)
         }));
      }
      let vtable = inner_vtable(&wrapped);
      // SAFETY: drops Discord's stream in place, once.
      unsafe { (vtable.drop)(wrapped.inner.data) };
      if vtable.size > 0
         && let Some(dealloc) = INSTALLED.get().and_then(|inst| inst.host_dealloc)
      {
         // SAFETY: Discord boxed the stream with its own allocator at this
         // size and alignment.
         unsafe { dealloc(wrapped.inner.data.cast(), vtable.size, vtable.align) };
      }
   }
}

/// Replaces `vec`'s contents with `new_body` while staying 100% compatible
/// with `Discord.exe`'s custom `#[global_allocator]`.
///
/// # Safety
///
/// `vec` is an owned host `Vec<u8>`.
unsafe fn replace_host_vec(
   vec: &mut RawVec,
   orig_len: usize,
   new_body: &[u8],
   installed: &Installed,
) {
   // Fast path: unchanged length and identical bytes.
   if new_body.len() == orig_len
      && (orig_len == 0
         || (!vec.ptr.is_null()
            // SAFETY: `vec.ptr` is valid for `orig_len` bytes.
            && unsafe { slice::from_raw_parts(vec.ptr, orig_len) } == new_body))
   {
      return;
   }
   // Fits inside existing host capacity: overwrite in place with zero
   // alloc/dealloc.
   if new_body.len() <= vec.cap && !vec.ptr.is_null() {
      // SAFETY: `vec.ptr` has capacity >= `new_body.len()`.
      unsafe { ptr::copy_nonoverlapping(new_body.as_ptr(), vec.ptr, new_body.len()) };
      vec.len = new_body.len();
      return;
   }
   // Needs growth: use the host's own allocator (`installed.host_alloc` or
   // `gpui::host_alloc`) and `__rust_dealloc`.
   let Some(dealloc) = installed.host_dealloc else {
      log::warn!("discord onResponse: cannot grow response body without host allocator");
      return;
   };
   let new_len = new_body.len();
   let Some(new_ptr) = host_alloc(new_len, 1) else {
      log::warn!("discord onResponse: cannot grow response body without host allocator");
      return;
   };
   // SAFETY: copies `new_len` bytes into freshly allocated host buffer.
   unsafe { ptr::copy_nonoverlapping(new_body.as_ptr(), new_ptr, new_len) };
   if vec.cap > 0 && !vec.ptr.is_null() {
      // SAFETY: frees old host buffer via host's `__rust_dealloc(ptr, cap, 1)`.
      unsafe { dealloc(vec.ptr, vec.cap, 1) };
   }
   vec.cap = new_len;
   vec.ptr = new_ptr;
   vec.len = new_len;
}

// ---------------------------------------------------------------------------
// High-level session capture, hook dispatch & `phoenix.discord.*` transport
// ---------------------------------------------------------------------------

/// Points a canceled message send or edit at a local 404, without its body, so
/// Discord marks the message failed. The network error
/// an empty URL gives makes Discord retry the message for about 45 s instead,
/// holding every later send and edit behind it.
fn fail_message(req: &mut HostRequest<'_>) -> bool {
   // SAFETY: reading live fields of the request.
   let (Some(url), method) = (unsafe { read_str(req.url) }, unsafe {
      read_method(req.method)
   }) else {
      return false;
   };
   api_path(url).is_some_and(|path| writes_message(&method, path)) && redirect_to_missing(req)
}

/// Points an API request at `target`, without its body, so no request reaches
/// Discord. A URL shorter than `target` moves to a buffer from Discord's
/// allocator. False when that fails, and the request is left as it was.
fn redirect_to_url(req: &mut HostRequest<'_>, target: &str) -> bool {
   if req.url.ptr.is_null() {
      return false;
   }
   if target.len() > req.url.cap {
      let Some(dealloc) = INSTALLED.get().and_then(|inst| inst.host_dealloc) else {
         return false;
      };
      let grown = host_vec(target.as_ptr(), target.len());
      if grown.len != target.len() {
         return false;
      }
      // SAFETY: the URL is a `String` from Discord's allocator, freed once
      // and replaced by one from the same allocator.
      unsafe { dealloc(req.url.ptr, req.url.cap, 1) };
      *req.url = grown;
   } else {
      // SAFETY: the URL's buffer holds `cap` bytes, and the old URL is no
      // longer read.
      unsafe { ptr::copy_nonoverlapping(target.as_ptr(), req.url.ptr, target.len()) };
      req.url.len = target.len();
   }
   if req.body.tag == req.bytes_tag && !req.body.bytes.vtable.is_null() {
      let body = &req.body.bytes;
      // SAFETY: drops the body's `Bytes` via its own vtable, once.
      unsafe { ((*body.vtable).drop)(body.data.load(Ordering::Relaxed), body.ptr, body.len) };
      req.body.tag = req.empty_tag;
   }
   true
}

/// Points an API request at [`missing`]'s local 404. False when the listener
/// is down or the URL can't be replaced, and the request is left as it was.
fn redirect_to_missing(req: &mut HostRequest<'_>) -> bool {
   missing::url().is_some_and(|failed| redirect_to_url(req, &failed))
}

/// Points an API request at [`missing`]'s listener, which answers it once
/// with `status` and `body`.
fn redirect_to_synthetic(req: &mut HostRequest<'_>, status: u16, body: Vec<u8>) -> bool {
   let Some(token) = missing::register(status, body) else {
      return false;
   };
   let redirected = missing::url_for(&token).is_some_and(|url| redirect_to_url(req, &url));
   if !redirected {
      missing::forget(&token);
   }
   redirected
}

/// A loopback listener that answers every request the way Discord's API answers
/// an unknown path, or once with a response an `onRequest` hook registered, so
/// a request Sunbird answers itself still gets a response from Discord's
/// transport without leaving the machine. Requests carry the session's
/// `authorization` header, so they are read only to find their end and never
/// kept.
mod missing {
   use std::{
      collections::HashMap,
      io::{
         Read,
         Write,
      },
      net::{
         Ipv4Addr,
         TcpListener,
         TcpStream,
      },
      sync::{
         LazyLock,
         Mutex,
         OnceLock,
         PoisonError,
      },
      thread,
      time::{
         Duration,
         Instant,
      },
   };

   const ANSWER: &[u8] = b"HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\
      content-length: 40\r\nconnection: close\r\n\r\n{\"message\": \"404: Not Found\", \"code\": 0}";
   /// Discord's request heads run a few KB, and a redirected request has no
   /// body.
   const MAX_HEAD: usize = 64 * 1024;
   const WAIT: Duration = Duration::from_secs(2);
   /// A request Discord cancels before sending never claims its response.
   const EXPIRY: Duration = Duration::from_secs(60);
   const MAX_PENDING: usize = 64;

   struct Pending {
      status: u16,
      body:   Vec<u8>,
      at:     Instant,
   }

   static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Mutex::default);

   fn port() -> Option<u16> {
      static PORT: OnceLock<Option<u16>> = OnceLock::new();
      *PORT.get_or_init(|| {
         let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .inspect_err(|err| log::error!("commands: no local 404 listener: {err}"))
            .ok()?;
         let port = listener.local_addr().ok()?.port();
         thread::Builder::new()
            .name("sunbird-404".to_owned())
            .spawn(move || {
               for stream in listener.incoming().flatten() {
                  thread::spawn(move || answer(stream));
               }
            })
            .inspect_err(|err| log::error!("commands: no local 404 listener: {err}"))
            .ok()?;
         Some(port)
      })
   }

   /// `http://127.0.0.1:<port>/0`, once the listener is up.
   pub fn url() -> Option<String> {
      port().map(|port| format!("http://127.0.0.1:{port}/0"))
   }

   pub fn url_for(token: &str) -> Option<String> {
      port().map(|port| format!("http://127.0.0.1:{port}/s/{token}"))
   }

   /// Holds `status` and `body` for the next request to [`url_for`] the
   /// returned token.
   pub fn register(status: u16, body: Vec<u8>) -> Option<String> {
      let token = phoenix_runtime::remote::random_token();
      let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
      pending.retain(|_, held| held.at.elapsed() < EXPIRY);
      if pending.len() >= MAX_PENDING {
         log::error!("discord onRequest: {MAX_PENDING} synthetic responses already wait");
         return None;
      }
      pending.insert(token.clone(), Pending {
         status,
         body,
         at: Instant::now(),
      });
      drop(pending);
      Some(token)
   }

   pub fn forget(token: &str) {
      PENDING
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(token);
   }

   /// The response registered for the request line's `/s/<token>`.
   fn claim(head: &[u8]) -> Option<Pending> {
      let line = head.split(|&byte| byte == b'\r').next()?;
      let path = std::str::from_utf8(line).ok()?.split(' ').nth(1)?;
      let token = path.strip_prefix("/s/")?;
      PENDING
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .remove(token)
   }

   fn answer(mut stream: TcpStream) {
      let _ = stream.set_read_timeout(Some(WAIT));
      let _ = stream.set_write_timeout(Some(WAIT));
      // Reading the whole head first keeps the close from resetting the
      // connection before the client reads the answer.
      let mut head = Vec::new();
      let mut chunk = [0; 4096];
      while !head.windows(4).any(|end| end == b"\r\n\r\n") && head.len() < MAX_HEAD {
         match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
         }
      }
      let claimed = claim(&head);
      drop(head);
      if let Some(Pending { status, body, .. }) = claimed {
         // HTTP allows an empty reason phrase, and Discord's client ignores it.
         let head = format!(
            "HTTP/1.1 {status} \r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n",
            body.len()
         );
         let _ = stream.write_all(head.as_bytes());
         let _ = stream.write_all(&body);
      } else {
         let _ = stream.write_all(ANSWER);
      }
      let _ = stream.shutdown(std::net::Shutdown::Write);
      // Waits for the client to close, so the close never resets the answer.
      let _ = stream.read(&mut chunk);
   }
}

/// Whether `method path` sends or edits a message, which Discord sends one
/// after another.
fn writes_message(method: &str, path: &str) -> bool {
   if method.eq_ignore_ascii_case("POST") {
      return send_channel_id(path).is_some();
   }
   let clean = path.split(['?', '#']).next().unwrap_or(path);
   let id = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
   method.eq_ignore_ascii_case("PATCH")
      && clean
         .strip_prefix("/channels/")
         .and_then(|rest| rest.split_once("/messages/"))
         .is_some_and(|(channel, message)| id(channel) && id(message))
}

/// Extracts the channel id from a send-message API path such as
/// `/channels/123456789/messages` (ignoring any query string).
#[must_use]
pub fn send_channel_id(path: &str) -> Option<&str> {
   let clean = path.split(['?', '#']).next().unwrap_or(path);
   let rest = clean.strip_prefix("/channels/")?;
   let id = rest.strip_suffix("/messages")?;
   (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
}

/// Desktop has no composer hook, so `phoenix.messages.onSend` runs on the
/// request that posts a message, before the request hooks, and its body comes
/// back beside their verdict.
fn observe(
   method: &str,
   url: &str,
   headers: &[(String, String)],
   body: &[u8],
) -> (Observed, Option<Vec<u8>>) {
   // The account switched to starts sending requests at once, whatever page
   // it opens on.
   phoenix_runtime::account::nudge();
   let path = api_path(url);
   let channel = path
      .filter(|_| method.eq_ignore_ascii_case("POST"))
      .and_then(send_channel_id);
   let sent = channel.map_or(RequestAction::Pass, |channel| {
      let engine = phoenix_runtime::engine();
      crate::js::ui::intercept_send_body(engine.as_deref(), channel, body)
   });
   let sent = match sent {
      RequestAction::Pass => None,
      RequestAction::Drop => return (Observed::Now(RequestAction::Drop), None),
      RequestAction::Respond { status, body } => {
         return (Observed::Now(RequestAction::Respond { status, body }), None);
      },
      RequestAction::Replace(body) => Some(body),
   };
   (
      observe_request(method, url, headers, sent.as_deref().unwrap_or(body)),
      sent,
   )
}

/// The request hooks' `action` on top of `onSend`'s body.
fn with_sent(action: RequestAction, sent: Option<Vec<u8>>) -> RequestAction {
   match action {
      RequestAction::Pass => sent.map_or(RequestAction::Pass, RequestAction::Replace),
      action => action,
   }
}

/// The URL and headers of a plugin's request to `path`, with the session of
/// the account in front.
fn front_session(
   path: &str,
   headers: Vec<(String, String)>,
) -> Result<(String, Vec<(String, String)>), DiscordError> {
   // Discord's own record of the account switched to last, the one plugins
   // are told is in front, so a request never goes out as another account
   // than the last switch named.
   let front = phoenix_runtime::state()
      .and_then(|state| phoenix_runtime::store::main_account(&state.files_dir()));
   // What the account's own clients sign in with, compared with each session
   // Discord's requests carried and dropped when this returns.
   let held = front
      .as_deref()
      .filter(|_| clients::kept())
      .map(clients::credentials_of);
   let holds = |credential: &str| {
      held
         .iter()
         .flatten()
         .any(|own| own.as_slice() == credential.as_bytes())
   };
   let account = if held.is_some() {
      Account::Holding(&holds)
   } else {
      static TOLD: Once = Once::new();
      TOLD.call_once(|| {
         let why = if front.is_some() {
            "Client::new is not hooked"
         } else {
            "Discord names no account in front"
         };
         log::warn!("discord desktop: {why}, so plugin requests use the latest session");
      });
      Account::Latest
   };
   session_request(account, path, headers)
}

/// Sends `method path` as the account in front, through Discord's API transport.
pub fn send(
   method: &str,
   path: &str,
   headers: Vec<(String, String)>,
   body: Vec<u8>,
) -> Result<Response, DiscordError> {
   let (url, merged) = front_session(path, headers)?;
   outgoing::send(method, &url, merged, body)
}

/// The app an authorize GET describes.
#[derive(Deserialize)]
struct AuthorizeInfo {
   application: AuthorizeApp,
}

#[derive(Deserialize)]
struct AuthorizeApp {
   name: String,
}

/// Discord's answer to an authorize POST. Phoenix's own authorize gets
/// `location` back on Android, docs.discord.food names it `url`.
#[derive(Deserialize)]
struct Authorized {
   #[serde(alias = "url")]
   location: String,
}

/// Asks the user in a native dialog, then authorizes with Phoenix's session.
/// Desktop has no authorize screen a link can open. The location holds a
/// credential and is never logged.
pub fn authorize(request: &Authorization) -> Result<String, DiscordError> {
   let path = format!(
      "/oauth2/authorize?client_id={}&response_type={}&redirect_uri={}&scope={}",
      url_encoded(&request.client_id),
      url_encoded(&request.response_type),
      url_encoded(&request.redirect_uri),
      url_encoded(&request.scopes.join(" ")),
   );
   let unexpected = |response: &Response| {
      DiscordError::Network {
         path:    "/oauth2/authorize".to_owned(),
         message: format!("unexpected answer, status {}", response.status),
      }
   };
   let info = send("GET", &path, Vec::new(), Vec::new())?;
   let name = serde_json::from_slice::<AuthorizeInfo>(&info.body)
      .map_err(|_| unexpected(&info))?
      .application
      .name;
   let body = format!(
      "{name} asks for: {}. Discord sends you back to {}.",
      request.scopes.join(", "),
      request.redirect_uri,
   );
   let picked = modal::ask(
      format!("Authorize {name}?"),
      Some(ModalSection::Text {
         title: None,
         text:  body,
      }),
      vec![
         ChoiceOption {
            label:  "Authorize".to_owned(),
            danger: false,
         },
         ChoiceOption {
            label:  "Cancel".to_owned(),
            danger: false,
         },
      ],
      AUTHORIZE_TIMEOUT,
   );
   if picked != 0 {
      return Err(DiscordError::Declined);
   }
   let reply = send(
      "POST",
      &path,
      vec![("content-type".to_owned(), "application/json".to_owned())],
      br#"{"authorize":true}"#.to_vec(),
   )?;
   serde_json::from_slice::<Authorized>(&reply.body)
      .map(|authorized| authorized.location)
      .map_err(|_| unexpected(&reply))
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn extracts_send_channel_id() {
      assert_eq!(
         send_channel_id("/channels/123456789012345678/messages"),
         Some("123456789012345678")
      );
      assert_eq!(send_channel_id("/channels/42/messages?nonce=1"), Some("42"));
      assert_eq!(send_channel_id("/channels/abc/messages"), None);
      assert_eq!(send_channel_id("/channels/42/typing"), None);
      assert_eq!(send_channel_id("/users/@me"), None);
   }

   #[test]
   fn finds_message_sends_and_edits() {
      assert!(writes_message("POST", "/channels/42/messages"));
      assert!(writes_message("PATCH", "/channels/42/messages/15?x=1"));
      assert!(!writes_message(
         "PATCH",
         "/channels/42/messages/15/reactions"
      ));
      assert!(!writes_message("POST", "/channels/42/messages/15/ack"));
      assert!(!writes_message("DELETE", "/channels/42/messages/15"));
      assert!(!writes_message("POST", "/science"));
   }

   #[test]
   fn rejects_relative_path_without_leading_slash() {
      let err = send("GET", "users/@me", Vec::new(), Vec::new());
      assert!(matches!(err, Err(DiscordError::Path { .. })));
   }

   #[test]
   fn standard_header_indices_match_http_crate() {
      assert_eq!(STANDARD_HEADERS[0], "accept");
      assert_eq!(STANDARD_HEADERS[14], "allow");
      assert_eq!(STANDARD_HEADERS[16], "authorization");
      assert_eq!(STANDARD_HEADERS[29], "content-type");
      assert_eq!(STANDARD_HEADERS[30], "cookie");
      assert_eq!(STANDARD_HEADERS[46], "location");
      assert_eq!(STANDARD_HEADERS[70], "user-agent");
      assert_eq!(STANDARD_HEADERS[80], "x-xss-protection");
   }

   #[test]
   fn owned_bytes_clone_and_drop_roundtrip() {
      let raw = make_owned_bytes(b"hello sunbird".to_vec());
      assert_eq!(raw.len, 13);
      // SAFETY: testing our own vtable clone + double drop.
      unsafe {
         let cloned = ((*raw.vtable).clone)(&raw.data, raw.ptr, raw.len);
         assert_eq!(read_bytes(&cloned), b"hello sunbird");
         ((*raw.vtable).drop)(raw.data.load(Ordering::Relaxed), raw.ptr, raw.len);
         ((*cloned.vtable).drop)(cloned.data.load(Ordering::Relaxed), cloned.ptr, cloned.len);
      }
   }
}
