//! Targeted invalidation of desktop GPUI entities.

use std::{
   collections::HashSet,
   ffi::c_void,
   mem,
   ptr,
   sync::{
      Mutex,
      MutexGuard,
      OnceLock,
      PoisonError,
   },
};

use phoenix_sigs::locate::gpui::{
   AppBorrow,
   EntitySlots,
   PostUpdateArg,
   ViewNotify,
};

const MAX_REGISTRATIONS: usize = 256;
const MAX_PENDING: usize = 256;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct EntityId {
   generation: u32,
   idx:        u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
   Messages,
   Members,
   Dms,
   Channels,
   ServerRail,
   ServerTooltip(u64),
   View(usize),
   Settings,
   Overlays,
}

/// Work for [`with_app`], handed the live `&mut App`.
pub type Task = Box<dyn FnOnce(*mut c_void) + Send>;

#[derive(Default)]
struct Queue {
   registrations: Vec<(Target, EntityId)>,
   pending:       HashSet<EntityId>,
   tasks:         Vec<Task>,
   wake_pending:  bool,
}

enum Enqueue {
   Unavailable,
   Coalesced,
   Post,
}

impl Queue {
   fn register(&mut self, key: Target, entity: EntityId) {
      if self
         .registrations
         .iter()
         .any(|&(target, id)| id == entity && target == key)
      {
         return;
      }
      if self.registrations.len() == MAX_REGISTRATIONS {
         self.registrations.remove(0);
      }
      self.registrations.push((key, entity));
   }

   fn enqueue(&mut self, targets: &[Target]) -> Enqueue {
      self.enqueue_matching(|target| targets.contains(&target))
   }

   fn enqueue_matching(&mut self, mut matches: impl FnMut(Target) -> bool) -> Enqueue {
      let entities = self
         .registrations
         .iter()
         .filter_map(|&(target, id)| matches(target).then_some(id))
         .collect::<HashSet<_>>();
      if entities.is_empty()
         || self.pending.len() + entities.difference(&self.pending).count() > MAX_PENDING
      {
         return Enqueue::Unavailable;
      }
      self.pending.extend(entities);
      if mem::replace(&mut self.wake_pending, true) {
         Enqueue::Coalesced
      } else {
         Enqueue::Post
      }
   }

   fn complete(&mut self) -> bool {
      self.wake_pending = !self.pending.is_empty() || !self.tasks.is_empty();
      self.wake_pending
   }

   fn prune(&mut self, dead: &HashSet<EntityId>) {
      self.registrations.retain(|(_, id)| !dead.contains(id));
      self.pending.retain(|id| !dead.contains(id));
   }
}

fn remove_dead(
   batch: &mut HashSet<EntityId>,
   mut live: impl FnMut(EntityId) -> bool,
) -> HashSet<EntityId> {
   batch.extract_if(|&id| !live(id)).collect()
}

type Notify = unsafe extern "C" fn(*mut c_void, u32, u32);
type Update = unsafe extern "C" fn(*mut c_void);
type StrongDrop = unsafe extern "C" fn(*const *mut usize);

struct Layout {
   view:          ViewNotify,
   app:           AppBorrow,
   notify:        Notify,
   finish_update: Update,
   post_update:   Update,
   strong_drop:   StrongDrop,
}

static LAYOUT: OnceLock<Layout> = OnceLock::new();
static QUEUE: OnceLock<Mutex<Queue>> = OnceLock::new();
static APP: OnceLock<App> = OnceLock::new();
static WAKE: OnceLock<transport::Wake> = OnceLock::new();

pub fn install(image: &phoenix_hook::image::Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   #[cfg(not(target_os = "linux"))]
   let _ = image;
   let found = crate::located::VIEW_NOTIFY
      .get(ix)
      .and_then(|view| crate::located::APP_BORROW.get(ix).map(|app| (view, app)));
   let (view, app) = match found {
      Ok(found) => found,
      Err(err) => {
         log::warn!("targeted GPUI redraw: {err}");
         return;
      },
   };
   // SAFETY: the locators check the native argument setup for the notification,
   // App update routines, and the last-strong-reference drop.
   let layout = unsafe {
      Layout {
         view,
         app,
         notify: mem::transmute::<usize, Notify>(view.notify),
         finish_update: mem::transmute::<usize, Update>(app.finish_update),
         post_update: mem::transmute::<usize, Update>(app.post_update),
         strong_drop: mem::transmute::<usize, StrongDrop>(app.strong_drop),
      }
   };
   let _ = LAYOUT.set(layout);
   #[cfg(target_os = "linux")]
   transport::install(image, ix);
}

pub fn available() -> bool {
   LAYOUT.get().is_some()
}

/// The composer render's Window argument index, its Context the next.
pub fn composer_window() -> Option<usize> {
   LAYOUT.get().map(|layout| layout.view.composer_window)
}

fn queue() -> MutexGuard<'static, Queue> {
   QUEUE
      .get_or_init(Mutex::default)
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
}

/// # Safety
///
/// Called on GPUI's UI thread with a live Window, or null.
pub unsafe fn read_current_view(window: *mut c_void) -> Option<EntityId> {
   let view = &LAYOUT.get()?.view;
   if window.is_null() {
      return None;
   }
   // SAFETY: the locator checked both Vec fields on this live, UI-owned Window.
   let (ptr, len) = unsafe {
      (
         window
            .cast::<*const EntityId>()
            .byte_add(view.entity_stack_ptr)
            .read(),
         window
            .cast::<usize>()
            .byte_add(view.entity_stack_len)
            .read(),
      )
   };
   if ptr.is_null() || len > isize::MAX as usize / size_of::<EntityId>() {
      return None;
   }
   let last = len.checked_sub(1)?;
   // SAFETY: last is within the initialized render stack on this UI thread.
   Some(unsafe { ptr.add(last).read() })
}

struct App {
   // One Weak count keeps the allocation header live after App teardown.
   cell:   usize,
   thread: std::thread::ThreadId,
}

/// # Safety
///
/// Called with a live App inside GPUI's UI-thread render, or null.
pub unsafe fn observe_app(app: *mut c_void) {
   let Some(layout) = LAYOUT.get() else { return };
   if APP.get().is_some() || app.is_null() {
      return;
   }
   let fields = &layout.app;
   // SAFETY: App::this is a Weak on this live App. Check its empty sentinel
   // and its provenance against the inline App in the Rc allocation.
   let cell = unsafe { app.cast::<*mut usize>().byte_add(fields.app_this).read() };
   if cell.is_null()
      || cell.addr() == usize::MAX
      || cell.wrapping_byte_add(fields.app_ptr).cast::<c_void>() != app
   {
      return;
   }
   // SAFETY: App::this keeps the header live, and all Rc owners are UI-thread
   // local. The live App passed in belongs to this exact allocation.
   let weak = unsafe {
      if cell.read() == 0 {
         return;
      }
      let weak = cell.add(1);
      let Some(count) = weak.read().checked_add(1) else {
         return;
      };
      weak.write(count);
      weak
   };
   if APP
      .set(App {
         cell:   cell.expose_provenance(),
         thread: std::thread::current().id(),
      })
      .is_err()
   {
      // SAFETY: the active render still owns the App while we release this count.
      unsafe { weak.write(weak.read() - 1) };
   } else {
      #[cfg(not(target_os = "linux"))]
      if let Some(wake) = transport::Wake::new() {
         let _ = WAKE.set(wake);
      }
   }
}

pub fn register(target: Target, entity: EntityId) {
   if APP.get().is_some() {
      queue().register(target, entity);
   }
}

pub fn invalidate(targets: &[Target]) -> bool {
   invalidate_with(|queue| queue.enqueue(targets))
}

fn invalidate_with(enqueue: impl FnOnce(&mut Queue) -> Enqueue) -> bool {
   let Some(wake) = WAKE.get() else { return false };
   let mut queue = queue();
   match enqueue(&mut queue) {
      Enqueue::Unavailable => false,
      Enqueue::Coalesced => true,
      Enqueue::Post => post(wake, &mut queue),
   }
}

pub fn invalidate_or_fallback(targets: &[Target]) {
   if !invalidate(targets) {
      crate::accessories::invalidate_discord_windows();
   }
}

/// # Safety
///
/// Called on GPUI's UI thread with the live Window of the current render, or null.
pub unsafe fn capture(target: Target, window: *mut c_void) {
   // SAFETY: the caller supplies the active Window on its UI thread.
   if let Some(entity) = unsafe { read_current_view(window) } {
      register(target, entity);
   }
}

/// Runs `task` with the live `&mut App` on GPUI's UI thread, inside an
/// update the way a listener runs. False, with `task` dropped unrun, before
/// Discord has drawn a chat bar or where this build has no transport.
pub fn with_app(task: Task) -> bool {
   let (Some(_), Some(wake)) = (APP.get(), WAKE.get()) else {
      return false;
   };
   let mut queue = queue();
   queue.tasks.push(task);
   mem::replace(&mut queue.wake_pending, true) || post(wake, &mut queue)
}

fn post(wake: &transport::Wake, queue: &mut Queue) -> bool {
   if wake.post() {
      true
   } else {
      queue.pending.clear();
      queue.tasks.clear();
      queue.wake_pending = false;
      false
   }
}

enum Borrow {
   Ready(AppGuard),
   Busy,
   Gone,
}

struct AppGuard {
   layout: &'static Layout,
   cell:   *mut usize,
   app:    *mut c_void,
}

impl AppGuard {
   const fn acquire(layout: &'static Layout, app: &App) -> Borrow {
      let cell = ptr::with_exposed_provenance_mut::<usize>(app.cell);
      let fields = &layout.app;
      // SAFETY: drain runs on GPUI's UI thread. Our Weak count keeps the
      // allocation header live. Read App fields only with a live strong count
      // and take the exclusive borrow before calling any host function.
      unsafe {
         let strong = cell;
         let count = strong.read();
         if count == 0 || count == usize::MAX {
            return Borrow::Gone;
         }
         let flag = cell.byte_add(fields.borrow_flag).cast::<isize>();
         if flag.read() != 0 {
            return Borrow::Busy;
         }
         let app = cell.byte_add(fields.app_ptr).cast::<c_void>();
         if cell.byte_add(fields.quitting).cast::<u8>().read() != 0 {
            return Borrow::Gone;
         }
         strong.write(count + 1);
         flag.write(-1);
         Borrow::Ready(Self { layout, cell, app })
      }
   }

   fn notify(&self, mut entities: HashSet<EntityId>) -> (HashSet<EntityId>, bool) {
      let layout = self.layout;
      let dead = remove_dead(&mut entities, |id| {
         // SAFETY: the guard keeps App alive and exclusively borrowed on the UI
         // thread, with the entity slot layout verified in GPUI.
         unsafe { is_live(self.app, &layout.app.entities, id) }
      });
      if entities.is_empty() {
         return (dead, false);
      }
      let notified = self.update(|app| {
         for id in entities {
            // SAFETY: `app` is this guard's App, inside its update.
            unsafe { (layout.notify)(app, id.generation, id.idx) };
         }
      });
      (dead, notified)
   }

   /// Runs `body` inside an App update and flushes its effects the way
   /// `App::update` does. False when the update depth would overflow.
   fn update(&self, body: impl FnOnce(*mut c_void)) -> bool {
      let layout = self.layout;
      // SAFETY: the guard keeps App alive and exclusively borrowed on the UI
      // thread, with the exact update-depth field and calls verified in GPUI.
      unsafe {
         let depth = self.app.cast::<usize>().byte_add(layout.app.update_depth);
         let Some(next) = depth.read().checked_add(1) else {
            return false;
         };
         depth.write(next);
         body(self.app);
         (layout.finish_update)(self.app);
         let arg = match layout.app.post_update_arg {
            PostUpdateArg::App => self.app,
            PostUpdateArg::AppThis => {
               self
                  .app
                  .byte_add(layout.app.app_this)
                  .cast::<*mut c_void>()
                  .read()
            },
         };
         (layout.post_update)(arg);
      }
      true
   }
}

impl Drop for AppGuard {
   fn drop(&mut self) {
      let fields = &self.layout.app;
      // SAFETY: this guard owns the borrow flag and one strong count. Native
      // drop_slow takes the address of an Rc pointer whose count reached zero.
      unsafe {
         self
            .cell
            .byte_add(fields.borrow_flag)
            .cast::<isize>()
            .write(0);
         let strong = self.cell;
         let count = strong.read() - 1;
         strong.write(count);
         if count == 0 {
            (self.layout.strong_drop)(&raw const self.cell);
         }
      }
   }
}

/// Whether the entity whose id `id` points at is still in `app`'s map.
///
/// # Safety
///
/// `app` is the live App on the UI thread and `id` points at an `EntityId`.
pub unsafe fn is_entity_live(app: *mut c_void, id: *const EntityId) -> bool {
   let Some(layout) = LAYOUT.get() else {
      return false;
   };
   // SAFETY: the caller's App and id, with the slot layout verified in GPUI.
   unsafe { is_live(app, &layout.app.entities, id.read()) }
}

/// # Safety
///
/// App is exclusively borrowed on the UI thread, with a located slot layout.
const unsafe fn is_live(app: *mut c_void, slots: &EntitySlots, id: EntityId) -> bool {
   let idx = id.idx as usize;
   // SAFETY: only read the slot if it is in the initialized part of this map.
   unsafe {
      let map = app.cast::<usize>().byte_add(slots.app_entities);
      if idx >= map.byte_add(slots.len).read() {
         return false;
      }
      let ptr = map.byte_add(slots.ptr).cast::<*const u8>().read();
      let Some(offset) = idx.checked_mul(slots.stride) else {
         return false;
      };
      if ptr.is_null() || offset > isize::MAX as usize - slots.stride {
         return false;
      }
      let slot = ptr.add(offset);
      slot.add(slots.vacant).read() & slots.vacant_mask == 0
         && slot.add(slots.generation).cast::<u32>().read_unaligned() == id.generation
   }
}

fn drain() {
   let (Some(layout), Some(app), Some(wake)) = (LAYOUT.get(), APP.get(), WAKE.get()) else {
      return;
   };
   if app.thread != std::thread::current().id() {
      return;
   }

   {
      let mut queue = queue();
      if queue.pending.is_empty() && queue.tasks.is_empty() {
         queue.wake_pending = false;
         drop(queue);
         return;
      }
      drop(queue);
   }
   let fallback = match AppGuard::acquire(layout, app) {
      Borrow::Ready(app) => {
         // GPUI callbacks can enqueue new work while effects are flushed.
         let tasks = mem::take(&mut queue().tasks);
         if !tasks.is_empty() {
            app.update(|cx| {
               for task in tasks {
                  let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(cx)));
               }
            });
         }
         let batch = mem::take(&mut queue().pending);
         let redraws = !batch.is_empty();
         let (dead, notified) = app.notify(batch);
         drop(app);
         let mut queue = queue();
         queue.prune(&dead);
         let post_failed = queue.complete() && !post(wake, &mut queue);
         drop(queue);
         post_failed || redraws && !notified
      },
      Borrow::Busy => {
         if wake.retry() {
            false
         } else {
            !post(wake, &mut queue())
         }
      },
      Borrow::Gone => {
         *queue() = Queue::default();
         true
      },
   };
   if fallback {
      crate::accessories::invalidate_discord_windows();
   }
}

#[cfg(windows)]
mod transport {
   use super::{
      c_void,
      drain,
      ptr,
   };

   pub(super) struct Wake(isize);

   const HWND_MESSAGE: isize = -3;
   const WM_SUNBIRD_NOTIFY: u32 = 0x0400 + 0x42;
   const WM_TIMER: u32 = 0x0113;
   const RETRY_TIMER: usize = 1;
   const RETRY_MS: u32 = 10;

   #[repr(C)]
   struct WindowClass {
      style:        u32,
      proc:         unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
      class_extra:  i32,
      window_extra: i32,
      instance:     *mut c_void,
      icon:         isize,
      cursor:       isize,
      background:   isize,
      menu:         *const u16,
      name:         *const u16,
   }

   #[link(name = "kernel32")]
   unsafe extern "system" {
      fn GetModuleHandleW(name: *const u16) -> *mut c_void;
   }

   #[link(name = "user32")]
   unsafe extern "system" {
      fn RegisterClassW(class: *const WindowClass) -> u16;
      fn CreateWindowExW(
         ex_style: u32,
         class: *const u16,
         name: *const u16,
         style: u32,
         x: i32,
         y: i32,
         width: i32,
         height: i32,
         parent: isize,
         menu: isize,
         instance: *mut c_void,
         param: *const c_void,
      ) -> isize;
      fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
      fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
      fn SetTimer(
         hwnd: isize,
         id: usize,
         elapsed: u32,
         proc: Option<unsafe extern "system" fn(isize, u32, usize, u32)>,
      ) -> usize;
      fn KillTimer(hwnd: isize, id: usize) -> i32;
   }

   fn create_wake_window() -> isize {
      // SAFETY: null selects the executable instance in this process.
      let instance = unsafe { GetModuleHandleW(ptr::null()) };
      let name = "SunbirdRedraw\0".encode_utf16().collect::<Vec<_>>();
      let class = WindowClass {
         style: 0,
         proc: window_proc,
         class_extra: 0,
         window_extra: 0,
         instance,
         icon: 0,
         cursor: 0,
         background: 0,
         menu: ptr::null(),
         name: name.as_ptr(),
      };
      // SAFETY: Win32 copies the class name during registration. The callback
      // is static, and HWND_MESSAGE binds the new window to this UI thread.
      unsafe {
         let atom = RegisterClassW(&raw const class);
         if atom == 0 {
            return 0;
         }
         CreateWindowExW(
            0,
            name.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            0,
            instance,
            ptr::null(),
         )
      }
   }

   impl Wake {
      pub(super) fn new() -> Option<Self> {
         let hwnd = create_wake_window();
         (hwnd != 0).then_some(Self(hwnd))
      }

      pub(super) fn post(&self) -> bool {
         // SAFETY: PostMessage takes a cross-thread HWND and queues the callback.
         (unsafe { PostMessageW(self.0, WM_SUNBIRD_NOTIFY, 0, 0) }) != 0
      }

      pub(super) fn retry(&self) -> bool {
         // SAFETY: the window and its timer belong to the calling UI thread.
         (unsafe { SetTimer(self.0, RETRY_TIMER, RETRY_MS, None) }) != 0
      }
   }

   unsafe extern "system" fn window_proc(
      hwnd: isize,
      msg: u32,
      wparam: usize,
      lparam: isize,
   ) -> isize {
      if super::WAKE.get().is_some_and(|wake| wake.0 == hwnd) {
         if msg == WM_SUNBIRD_NOTIFY {
            drain();
            return 0;
         }
         if msg == WM_TIMER && wparam == RETRY_TIMER {
            // SAFETY: this callback runs on the HWND's thread for its own timer.
            unsafe { KillTimer(hwnd, RETRY_TIMER) };
            drain();
            return 0;
         }
      }
      // SAFETY: Win32 supplied the arguments to this window's procedure.
      unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
   }
}

#[cfg(target_os = "macos")]
mod transport {
   use super::{
      c_void,
      drain,
      ptr,
   };

   unsafe extern "C" {
      static _dispatch_main_q: u8;
      fn dispatch_async_f(queue: *const u8, ctx: *mut c_void, callback: extern "C" fn(*mut c_void));
      fn dispatch_after_f(
         when: u64,
         queue: *const u8,
         ctx: *mut c_void,
         callback: extern "C" fn(*mut c_void),
      );
      fn dispatch_time(when: u64, delta: i64) -> u64;
   }

   pub(super) struct Wake(usize);

   impl Wake {
      pub(super) fn new() -> Option<Self> {
         // SAFETY: libdispatch provides the process-wide main queue.
         unsafe {
            (libc::pthread_main_np() != 0)
               .then_some(Self((&raw const _dispatch_main_q).expose_provenance()))
         }
      }

      pub(super) fn post(&self) -> bool {
         // SAFETY: libdispatch owns the main queue and the callback needs no context.
         unsafe {
            dispatch_async_f(
               ptr::with_exposed_provenance(self.0),
               ptr::null_mut(),
               callback,
            );
         }
         true
      }

      pub(super) fn retry(&self) -> bool {
         // SAFETY: the deadline and main queue are supplied by libdispatch.
         unsafe {
            dispatch_after_f(
               dispatch_time(0, 10_000_000),
               ptr::with_exposed_provenance(self.0),
               ptr::null_mut(),
               callback,
            );
         }
         true
      }
   }

   extern "C" fn callback(_: *mut c_void) {
      drain();
   }
}

#[cfg(target_os = "linux")]
mod transport {
   use std::{
      os::fd::{
         AsRawFd,
         FromRawFd,
         OwnedFd,
         RawFd,
      },
      sync::OnceLock,
   };

   use phoenix_hook::image::Image;
   use phoenix_sigs::locate::gpui::LinuxEventLoop;

   use super::{
      APP,
      WAKE,
      c_void,
      drain,
      mem,
   };

   // calloop's Result is returned through rdi; the LoopData pointer is in rsi.
   type Dispatch =
      unsafe extern "C" fn(*mut c_void, *const c_void, u64, u32, *mut c_void) -> *mut c_void;

   static ORIGINAL: OnceLock<Dispatch> = OnceLock::new();
   static OFFSETS: OnceLock<LinuxEventLoop> = OnceLock::new();

   pub(super) fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
      let offsets = match crate::located::LINUX_EVENT_LOOP.get(ix) {
         Ok(found) => found,
         Err(err) => {
            log::warn!("targeted GPUI redraw: {err}");
            return;
         },
      };
      let _ = OFFSETS.set(offsets);
      // SAFETY: the located calloop entry takes the five SysV slots forwarded by
      // detour.
      if let Some(original) = unsafe {
         crate::hook::<Dispatch>(
            image,
            offsets.dispatch_events,
            detour as *const () as usize,
            "calloop redraw wake",
         )
      } {
         let _ = ORIGINAL.set(original);
      }
   }

   unsafe extern "C" fn detour(
      out: *mut c_void,
      data: *const c_void,
      seconds: u64,
      nanos: u32,
      state: *mut c_void,
   ) -> *mut c_void {
      let ui_thread = APP
         .get()
         .is_some_and(|app| app.thread == std::thread::current().id());
      if ui_thread
         && WAKE.get().is_none()
         && let Some(offsets) = OFFSETS.get()
      {
         // SAFETY: the host supplied the live LoopData and owns its Rc chain during
         // dispatch.
         if let Some(wake) = unsafe { create_wake(data, offsets) } {
            let _ = WAKE.set(wake);
         }
      }

      // SAFETY: the trampoline gets every original argument and writes to the host's
      // return slot.
      let result = unsafe { (ORIGINAL.wait())(out, data, seconds, nanos, state) };
      if ui_thread && let Some(wake) = WAKE.get() {
         let posted = read_ready(&wake.event);
         let retry = read_ready(&wake.timer);
         if posted || retry {
            drain();
         }
      }
      result
   }

   pub(super) struct Wake {
      event: OwnedFd,
      timer: OwnedFd,
   }

   unsafe fn create_wake(data: *const c_void, offsets: &LinuxEventLoop) -> Option<Wake> {
      if data.is_null() {
         return None;
      }
      // SAFETY: each located link is a live pointer in the LoopData's Rc chain.
      let epoll = unsafe {
         let inner = data
            .byte_add(offsets.loop_inner)
            .cast::<*const c_void>()
            .read();
         if inner.is_null() {
            return None;
         }
         let poller = inner
            .byte_add(offsets.poller_rc)
            .cast::<*const c_void>()
            .read();
         if poller.is_null() {
            return None;
         }
         poller.byte_add(offsets.epoll_fd).cast::<RawFd>().read()
      };
      if epoll < 0 {
         return None;
      }
      // SAFETY: these calls have no pointer arguments. Each successful result is a
      // new fd.
      let (event, timer) = unsafe {
         let event = libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC);
         if event < 0 {
            return None;
         }
         let event = OwnedFd::from_raw_fd(event);
         let timer = libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
         );
         if timer < 0 {
            return None;
         }
         (event, OwnedFd::from_raw_fd(timer))
      };
      for fd in [&event, &timer] {
         // polling filters this key out before calloop dispatches sources.
         let mut entry = libc::epoll_event {
            events: libc::EPOLLIN.cast_unsigned(),
            u64:    u64::MAX,
         };
         // SAFETY: epoll is borrowed from the live poller. The kernel copies entry.
         if unsafe { libc::epoll_ctl(epoll, libc::EPOLL_CTL_ADD, fd.as_raw_fd(), &raw mut entry) }
            != 0
         {
            return None;
         }
      }
      Some(Wake { event, timer })
   }

   impl Wake {
      pub(super) fn post(&self) -> bool {
         let increment = 1_u64;
         // SAFETY: eventfd consumes exactly one initialized u64 from the caller.
         (unsafe {
            libc::write(
               self.event.as_raw_fd(),
               (&raw const increment).cast(),
               size_of::<u64>(),
            )
         }) == 8
      }

      pub(super) fn retry(&self) -> bool {
         let timer = libc::itimerspec {
            it_interval: libc::timespec {
               tv_sec:  0,
               tv_nsec: 0,
            },
            it_value:    libc::timespec {
               tv_sec:  0,
               tv_nsec: 10_000_000,
            },
         };
         // SAFETY: timer is initialized and the caller does not request the previous
         // value.
         (unsafe {
            libc::timerfd_settime(
               self.timer.as_raw_fd(),
               0,
               &raw const timer,
               std::ptr::null_mut(),
            )
         }) == 0
      }
   }

   fn read_ready(fd: &OwnedFd) -> bool {
      let mut count = mem::MaybeUninit::<u64>::uninit();
      // SAFETY: the nonblocking fd writes at most one u64 into the aligned buffer.
      (unsafe { libc::read(fd.as_raw_fd(), count.as_mut_ptr().cast(), size_of::<u64>()) }) == 8
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   const KEY: Target = Target::View(2);
   const OTHER: Target = Target::View(3);

   const fn entity(idx: u32) -> EntityId {
      EntityId { generation: 1, idx }
   }

   #[test]
   fn coalesces_through_drain_and_fans_out_to_popouts() {
      let mut queue = Queue::default();
      assert!(matches!(queue.enqueue(&[KEY]), Enqueue::Unavailable));
      queue.register(KEY, entity(1));
      queue.register(KEY, entity(2));
      queue.register(OTHER, entity(3));
      assert!(matches!(queue.enqueue(&[KEY]), Enqueue::Post));
      assert!(matches!(queue.enqueue(&[KEY]), Enqueue::Coalesced));
      assert_eq!(
         mem::take(&mut queue.pending),
         HashSet::from([entity(1), entity(2)])
      );
      assert!(matches!(queue.enqueue(&[OTHER]), Enqueue::Coalesced));
      assert!(queue.complete());
      assert_eq!(mem::take(&mut queue.pending), HashSet::from([entity(3)]));
      assert!(!queue.complete());
      assert!(matches!(queue.enqueue(&[KEY]), Enqueue::Post));
   }

   #[test]
   fn isolates_server_tooltips_by_guild() {
      let mut queue = Queue::default();
      let guild = Target::ServerTooltip(1);
      let other = Target::ServerTooltip(2);
      queue.register(guild, entity(1));
      queue.register(other, entity(2));
      queue.register(Target::ServerRail, entity(3));
      assert!(matches!(queue.enqueue(&[guild]), Enqueue::Post));
      assert_eq!(mem::take(&mut queue.pending), HashSet::from([entity(1)]));
      assert!(matches!(queue.enqueue(&[other]), Enqueue::Coalesced));
      assert_eq!(queue.pending, HashSet::from([entity(2)]));
   }

   #[test]
   fn registry_and_queue_are_bounded() {
      let mut queue = Queue::default();
      for idx in 0..u32::try_from(MAX_REGISTRATIONS).unwrap() {
         queue.register(KEY, entity(idx));
      }
      assert!(matches!(queue.enqueue(&[KEY]), Enqueue::Post));
      queue.register(OTHER, entity(u32::MAX));
      assert_eq!(queue.registrations.len(), MAX_REGISTRATIONS);
      assert!(matches!(queue.enqueue(&[OTHER]), Enqueue::Unavailable));
      assert_eq!(queue.pending.len(), MAX_PENDING);
      queue.prune(&HashSet::from([entity(0), entity(1)]));
      assert_eq!(queue.registrations.len(), MAX_REGISTRATIONS - 1);
      assert!(matches!(queue.enqueue(&[OTHER]), Enqueue::Coalesced));
   }

   #[test]
   fn sidebar_union_uses_one_mounted_target_and_falls_back_after_pruning() {
      let mut queue = Queue::default();
      let id = entity(1);
      let targets = &[Target::Members, Target::Dms];
      queue.register(Target::Dms, id);
      queue.register(Target::Dms, id);
      assert_eq!(queue.registrations.len(), 1);
      assert!(matches!(queue.enqueue(targets), Enqueue::Post));
      assert_eq!(queue.pending, HashSet::from([id]));

      queue.register(Target::Members, id);
      assert_eq!(queue.registrations.len(), 2);
      assert!(matches!(queue.enqueue(targets), Enqueue::Coalesced));
      assert_eq!(queue.pending, HashSet::from([id]));
      let mut batch = mem::take(&mut queue.pending);
      let dead = remove_dead(&mut batch, |_| false);
      assert!(batch.is_empty());
      assert_eq!(dead, HashSet::from([id]));
      queue.prune(&dead);
      assert!(!queue.complete());
      assert!(matches!(queue.enqueue(targets), Enqueue::Unavailable));
   }
}
