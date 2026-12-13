// hooks libdiscord_gateway's SocketSink::start_send vtable slot for
// phoenix.gateway.onSend, and its streams' poll_next to hand the gateway the
// events plugins enqueue

use std::{
   collections::VecDeque,
   ffi::c_void,
   panic::{
      self,
      AssertUnwindSafe,
   },
   ptr,
   slice,
   str,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
   },
   task::Waker,
   time::{
      Duration,
      Instant,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::gateway::{
   SendAction,
   observe_send,
};
use phoenix_sigs::{
   Found,
   locate::gateway::{
      self,
      GatewayRecv,
      WS_MESSAGE_TEXT_TAG,
   },
};
use serde::Serialize;
use serde_json::value::RawValue;

use crate::{
   discord::{
      HostAllocFn,
      HostDeallocFn,
      RawVec,
      host_allocator,
   },
   located::LazyIndex,
};

const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[repr(C)]
struct RawWsMessage {
   tag:     u64,
   payload: RawVec,
}

// sret in arg 0, self in arg 1, indirect WsMessage* in arg 2 on both Win64 and SysV
type StartSendFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut RawWsMessage) -> *mut c_void;

struct Installed {
   start_send:   StartSendFn,
   ok_tag:       u64,
   host_alloc:   Option<HostAllocFn>,
   host_dealloc: Option<HostDeallocFn>,
}

static INSTALLED: OnceLock<Installed> = OnceLock::new();

// out (Poll<Option<WsMessage>>, sret), self, &mut Context
type PollNextFn = unsafe extern "C" fn(*mut RawWsMessage, *mut c_void, *mut c_void) -> *mut c_void;

const POLL_NEXT_DETOURS: [PollNextFn; 2] = [poll_next_detour::<0>, poll_next_detour::<1>];
static POLL_NEXT: [OnceLock<PollNextFn>; 2] = [OnceLock::new(), OnceLock::new()];

// heartbeat acks wake each gateway stream about every 41 s, so one quiet for
// longer is closed
const STREAM_IDLE: Duration = Duration::from_secs(120);

/// A frame for each stream open when it was queued. Desktop opens a gateway
/// per signed-in account, and nothing here tells which account a frame is
/// for, so every one gets it, and the others ignore a nonce they never sent.
struct Frame {
   /// A frame queued while no socket is open must not land on the next one's
   /// handshake, nor outlive its queue entry in `phoenix_runtime::gateway`.
   expires: Instant,
   text:    String,
   streams: Vec<usize>,
}

struct Stream {
   at:            usize,
   polled:        Instant,
   waker:         Waker,
   /// Set when the last poll returned an injected frame so the next poll yields
   /// to the real socket instead of starving it.
   injected_last: bool,
}

static FRAMES: Mutex<VecDeque<Frame>> = Mutex::new(VecDeque::new());
static STREAMS: Mutex<Vec<Stream>> = Mutex::new(Vec::new());

#[derive(Serialize)]
struct Dispatch<'a, T> {
   op: u8,
   s:  Option<u64>,
   t:  &'a str,
   d:  &'a T,
}

pub fn install(image: &Image<'static>, ix: &LazyIndex<'_>) {
   let found = match crate::located::get("gateway::send", || gateway::send(ix)) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("gateway send: {err}, phoenix.gateway.onSend inactive");
         return;
      },
   };
   // located first, since the start_send swap hides the SocketSink
   let recv = crate::located::get("gateway::recv", || gateway::recv(ix));

   let (start_send_addr, detour_addr) = if crate::X86_CODE {
      (found.start_send_fn, start_send_detour as *const () as usize)
   } else {
      let (Some(orig), Some(detour)) = (
         phoenix_hook::image::sret_caller(found.start_send_fn),
         phoenix_hook::image::sret_callee(start_send_detour as *const () as usize),
      ) else {
         log::warn!("gateway send: no memory for arm64 sret thunks");
         return;
      };
      (orig, detour)
   };

   let (host_alloc, host_dealloc) = host_allocator();
   // SAFETY: start_send_addr is the verified SocketSink::start_send entry (or
   // its arm64 sret_caller thunk).
   let start_send = unsafe { std::mem::transmute::<usize, StartSendFn>(start_send_addr) };
   let _ = INSTALLED.set(Installed {
      start_send,
      ok_tag: found.ok_tag,
      host_alloc,
      host_dealloc,
   });

   let writes = found
      .start_send_slots
      .iter()
      .map(|&slot| (slot, detour_addr))
      .collect::<Vec<_>>();
   // SAFETY: each slot is a verified .rdata vtable slot holding start_send_fn.
   match unsafe { image.swap_words(&writes) } {
      Ok(_) => log::info!(
         "gateway send: hooked {} SocketSink::start_send slots",
         found.start_send_slots.len(),
      ),
      Err(err) => log::error!("gateway send: failed to swap vtable slots: {err}"),
   }

   install_recv(image, recv, host_alloc.is_some());
}

fn install_recv(image: &Image<'static>, located: Found<GatewayRecv>, can_alloc: bool) {
   if !can_alloc {
      log::warn!("gateway receive: no host allocator, frames can't be injected");
      return;
   }
   let streams = match located {
      Ok(found) => found.streams,
      Err(err) => {
         log::warn!("gateway receive: {err}, frames can't be injected");
         return;
      },
   };
   if streams.len() > POLL_NEXT_DETOURS.len() {
      log::warn!(
         "gateway receive: {} streams, expected at most 2",
         streams.len()
      );
      return;
   }

   let mut writes = Vec::new();
   for ((stream, detour), original) in streams.iter().zip(POLL_NEXT_DETOURS).zip(&POLL_NEXT) {
      let (poll_next, detour) = if crate::X86_CODE {
         (Some(stream.poll_next), Some(detour as *const () as usize))
      } else {
         (
            phoenix_hook::image::sret_caller(stream.poll_next),
            phoenix_hook::image::sret_callee(detour as *const () as usize),
         )
      };
      let (Some(poll_next), Some(detour)) = (poll_next, detour) else {
         log::warn!("gateway receive: no memory for arm64 sret thunks");
         return;
      };
      // SAFETY: poll_next is a verified dyn Stream poll_next entry (or its
      // arm64 sret_caller thunk).
      let _ = original.set(unsafe { std::mem::transmute::<usize, PollNextFn>(poll_next) });
      writes.extend(stream.slots.iter().map(|&slot| (slot, detour)));
   }
   // SAFETY: each slot is a verified vtable slot holding its stream's
   // poll_next.
   match unsafe { image.swap_words(&writes) } {
      Ok(_) => {
         log::info!(
            "gateway receive: hooked {} stream poll_next slots",
            writes.len()
         );
      },
      Err(err) => log::error!("gateway receive: failed to swap vtable slots: {err}"),
   }
}

/// Hands each open gateway a dispatch frame for `event` with `data` as its
/// `d`, until `expires`. It carries no sequence number, so heartbeats and
/// resumes keep Discord's.
pub fn inject_raw(event: &str, data: &str, expires: Instant) {
   if POLL_NEXT[0].get().is_none() {
      return;
   }
   let Ok(raw) = RawValue::from_string(data.to_owned()) else {
      return;
   };
   if let Ok(frame) = encode_dispatch(event, &raw) {
      queue_frame(frame, expires);
   }
}

fn encode_dispatch(event: &str, data: &impl Serialize) -> serde_json::Result<String> {
   serde_json::to_string(&Dispatch {
      op: 0,
      s:  None,
      t:  event,
      d:  data,
   })
}

fn queue_frame(frame: String, expires: Instant) {
   let open = {
      let mut streams = STREAMS.lock().unwrap_or_else(PoisonError::into_inner);
      streams.retain(|stream| stream.polled.elapsed() < STREAM_IDLE);
      streams
         .iter()
         .map(|stream| (stream.at, stream.waker.clone()))
         .collect::<Vec<_>>()
   };
   if open.is_empty() {
      return;
   }
   {
      let mut frames = FRAMES.lock().unwrap_or_else(PoisonError::into_inner);
      prune_frames(&mut frames, Instant::now());
      frames.push_back(Frame {
         expires,
         text: frame,
         streams: open.iter().map(|(at, _)| *at).collect(),
      });
   }
   for (_, waker) in open {
      waker.wake();
   }
}

fn record_poll(streams: &mut Vec<Stream>, at: usize, waker: &Waker, now: Instant) -> bool {
   if let Some(stream) = streams.iter_mut().find(|stream| stream.at == at) {
      stream.polled = now;
      if !stream.waker.will_wake(waker) {
         stream.waker.clone_from(waker);
      }
      std::mem::replace(&mut stream.injected_last, false)
   } else {
      streams.retain(|stream| now.saturating_duration_since(stream.polled) < STREAM_IDLE);
      streams.push(Stream {
         at,
         polled: now,
         waker: waker.clone(),
         injected_last: false,
      });
      false
   }
}

fn prune_frames(frames: &mut VecDeque<Frame>, now: Instant) {
   frames.retain(|frame| now < frame.expires && !frame.streams.is_empty());
}

fn has_pending_frame(frames: &mut VecDeque<Frame>, at: usize, now: Instant) -> bool {
   prune_frames(frames, now);
   frames.iter().any(|frame| frame.streams.contains(&at))
}

fn take_frame(frames: &mut VecDeque<Frame>, at: usize, now: Instant) -> Option<String> {
   prune_frames(frames, now);
   frames.iter_mut().find_map(|frame| {
      let index = frame.streams.iter().position(|&stream| stream == at)?;
      frame.streams.swap_remove(index);
      Some(frame.text.clone())
   })
}

unsafe extern "C" fn poll_next_detour<const STREAM: usize>(
   out: *mut RawWsMessage,
   this: *mut c_void,
   cx: *mut c_void,
) -> *mut c_void {
   let original = POLL_NEXT[STREAM]
      .get()
      .expect("poll_next_detour only runs after POLL_NEXT is set");

   let injected = panic::catch_unwind(AssertUnwindSafe(|| {
      // SAFETY: cx is the poll's &mut Context, whose first word is its &Waker.
      let waker = unsafe { &**cx.cast::<*const Waker>() };
      let at = this.addr();
      let yield_to_real = {
         let mut streams = STREAMS.lock().unwrap_or_else(PoisonError::into_inner);
         record_poll(&mut streams, at, waker, Instant::now())
      };
      if yield_to_real {
         let pending = {
            let mut frames = FRAMES.lock().unwrap_or_else(PoisonError::into_inner);
            has_pending_frame(&mut frames, at, Instant::now())
         };
         if pending {
            waker.wake_by_ref();
         }
         return false;
      }
      let frame = {
         let mut frames = FRAMES.lock().unwrap_or_else(PoisonError::into_inner);
         take_frame(&mut frames, at, Instant::now())
      };
      let Some(frame) = frame else {
         return false;
      };
      // SAFETY: out is the caller's Poll<Option<WsMessage>> slot, and
      // Ready(Some(Text)) shares WsMessage's layout.
      let written = unsafe { write_host_text(out, frame.as_bytes()) };
      if written {
         let mut streams = STREAMS.lock().unwrap_or_else(PoisonError::into_inner);
         if let Some(stream) = streams.iter_mut().find(|stream| stream.at == at) {
            stream.injected_last = true;
         }
      }
      written
   }))
   .unwrap_or_else(|_| {
      log::error!("gateway receive: poll_next_detour panicked");
      false
   });

   if injected {
      return out.cast();
   }
   // SAFETY: forwards to the stream's original poll_next.
   unsafe { original(out, this, cx) }
}

unsafe fn write_host_text(out: *mut RawWsMessage, text: &[u8]) -> bool {
   let Some(alloc) = INSTALLED.get().and_then(|installed| installed.host_alloc) else {
      return false;
   };
   // SAFETY: host __rust_alloc(len, 1), freed by the gateway when it drops
   // the String.
   let ptr = unsafe { alloc(text.len(), 1) };
   if ptr.is_null() {
      return false;
   }
   // SAFETY: freshly allocated buffer of text.len() bytes.
   unsafe { ptr::copy_nonoverlapping(text.as_ptr(), ptr, text.len()) };
   // SAFETY: out is writable for a WsMessage.
   unsafe {
      out.write(RawWsMessage {
         tag:     WS_MESSAGE_TEXT_TAG,
         payload: RawVec {
            cap: text.len(),
            ptr,
            len: text.len(),
         },
      });
   }
   true
}

unsafe extern "C" fn start_send_detour(
   sret: *mut c_void,
   this: *mut c_void,
   item: *mut RawWsMessage,
) -> *mut c_void {
   let installed = INSTALLED
      .get()
      .expect("start_send_detour only runs after INSTALLED is set");

   let mut dropped = false;
   if !item.is_null()
      && panic::catch_unwind(AssertUnwindSafe(|| {
         // SAFETY: item is an owned WsMessage passed indirectly to start_send.
         let msg = unsafe { &mut *item };
         if msg.tag != WS_MESSAGE_TEXT_TAG
            || msg.payload.ptr.is_null()
            || msg.payload.len == 0
            || msg.payload.len > msg.payload.cap
            || msg.payload.len > MAX_FRAME_LEN
         {
            return;
         }
         // SAFETY: msg.payload is a valid host String for msg.payload.len bytes.
         let bytes = unsafe { slice::from_raw_parts(msg.payload.ptr, msg.payload.len) };
         let Ok(text) = str::from_utf8(bytes) else {
            return;
         };
         if !text.trim_start().starts_with('{') {
            return;
         }
         match observe_send(text) {
            SendAction::Pass => {},
            SendAction::Drop => {
               // SAFETY: msg.payload is owned by start_send and will not be forwarded.
               unsafe { free_host_vec(&mut msg.payload, installed) };
               dropped = true;
            },
            SendAction::Replace(new_json) => {
               // SAFETY: msg.payload is an owned host String.
               unsafe { replace_host_string(&mut msg.payload, new_json.as_bytes(), installed) };
            },
         }
      }))
      .is_err()
   {
      log::error!("gateway send: start_send_detour panicked");
   }

   if dropped {
      if !sret.is_null() {
         // SAFETY: sret points to caller's Result<(), WsError>; writing ok_tag constructs Ok(()).
         unsafe { sret.cast::<u64>().write(installed.ok_tag) };
      }
      return sret;
   }

   // SAFETY: forwards to original SocketSink::start_send with the original or rewritten message.
   unsafe { (installed.start_send)(sret, this, item) }
}

unsafe fn free_host_vec(vec: &mut RawVec, installed: &Installed) {
   if vec.cap > 0
      && !vec.ptr.is_null()
      && let Some(dealloc) = installed.host_dealloc
   {
      // SAFETY: buffer came from host's global allocator with align 1.
      unsafe { dealloc(vec.ptr, vec.cap, 1) };
   }
   vec.cap = 0;
   vec.ptr = ptr::null_mut();
   vec.len = 0;
}

unsafe fn replace_host_string(vec: &mut RawVec, new_bytes: &[u8], installed: &Installed) {
   if new_bytes.len() <= vec.cap && !vec.ptr.is_null() {
      // SAFETY: existing host allocation has enough capacity.
      unsafe { ptr::copy_nonoverlapping(new_bytes.as_ptr(), vec.ptr, new_bytes.len()) };
      vec.len = new_bytes.len();
      return;
   }
   let (Some(alloc), Some(dealloc)) = (installed.host_alloc, installed.host_dealloc) else {
      log::warn!("gateway.onSend: cannot grow outgoing payload without host allocator");
      return;
   };
   let new_len = new_bytes.len();
   // SAFETY: host __rust_alloc(new_len, 1).
   let new_ptr = unsafe { alloc(new_len, 1) };
   if new_ptr.is_null() {
      return;
   }
   // SAFETY: freshly allocated buffer of new_len bytes.
   unsafe { ptr::copy_nonoverlapping(new_bytes.as_ptr(), new_ptr, new_len) };
   if vec.cap > 0 && !vec.ptr.is_null() {
      // SAFETY: frees old host buffer with matching align 1.
      unsafe { dealloc(vec.ptr, vec.cap, 1) };
   }
   vec.cap = new_len;
   vec.ptr = new_ptr;
   vec.len = new_len;
}

