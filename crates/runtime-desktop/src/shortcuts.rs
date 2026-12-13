//! Keyboard shortcuts for `phoenix.ui.addShortcut`. Discord's UI thread only
//! checks the pressed key against what plugins registered and hands a match to
//! a worker, which runs the handlers, so the window never waits for the
//! plugin engine.

use std::sync::{
   Arc,
   Mutex,
   OnceLock,
   PoisonError,
   mpsc,
};

use phoenix_runtime::ShortcutSpec as Shortcut;

/// The keys plugins registered, each with how many handlers hold it.
static KEYS: Mutex<Vec<(Shortcut, usize)>> = Mutex::new(Vec::new());
static WORKER: OnceLock<mpsc::Sender<Shortcut>> = OnceLock::new();
/// The wasm plugins' shortcuts by their ids.
static WASM: Mutex<Vec<(u64, Shortcut)>> = Mutex::new(Vec::new());
/// Takes the next shortcut pressed instead of its handlers while a settings
/// page records one, and says whether it did.
type Recorder = Box<dyn FnOnce(&Shortcut) -> bool + Send>;
static RECORDING: Mutex<Option<Recorder>> = Mutex::new(None);

/// Hands the next key pressed with Ctrl or Alt to `then` instead of its
/// handlers, unless `then` declines it.
pub fn record(then: impl FnOnce(&Shortcut) -> bool + Send + 'static) {
   *RECORDING.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(then));
}

/// Stops a [`record`] that has caught no key yet.
pub fn stop_recording() {
   RECORDING.lock().unwrap_or_else(PoisonError::into_inner).take();
}

/// Holds `shortcut` for wasm shortcut `id`.
pub fn hold_wasm(id: u64, shortcut: Shortcut) {
   hold(&shortcut);
   WASM.lock().unwrap_or_else(PoisonError::into_inner).push((id, shortcut));
}

/// Lets wasm shortcut `id` go.
pub fn release_wasm(id: u64) {
   let mut wasm = WASM.lock().unwrap_or_else(PoisonError::into_inner);
   let Some(at) = wasm.iter().position(|(held, _)| *held == id) else {
      return;
   };
   let (_, shortcut) = wasm.remove(at);
   drop(wasm);
   release(&shortcut);
}

/// Starts taking `shortcut` from Discord, until the matching [`release`].
pub fn hold(shortcut: &Shortcut) {
   if !native_available() {
      phoenix_ui_desktop::set_shortcut_handler(take_legacy);
   }
   let mut keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
   match keys.iter_mut().find(|(key, _)| key == shortcut) {
      Some((_, holders)) => *holders += 1,
      None => keys.push((shortcut.clone(), 1)),
   }
}

/// Leaves `shortcut` to Discord again once no handler holds it.
pub fn release(shortcut: &Shortcut) {
   let mut keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some((_, holders)) = keys.iter_mut().find(|(key, _)| key == shortcut) {
      *holders = holders.saturating_sub(1);
   }
   keys.retain(|&(_, holders)| holders > 0);
}

#[cfg(any(x86_desktop, target_os = "macos"))]
fn native_available() -> bool {
   crate::gpui_shortcuts::ready()
}

#[cfg(not(any(x86_desktop, target_os = "macos")))]
const fn native_available() -> bool {
   false
}

pub fn key_name(key: &str) -> Option<Arc<str>> {
   if key.is_empty() || key.len() > 32 || key.chars().any(char::is_control) {
      return None;
   }
   if !native_available() && !matches!(key.as_bytes(), [byte] if byte.is_ascii_alphanumeric()) {
      return None;
   }
   Some(key.to_ascii_lowercase().into())
}

fn take_legacy(shortcut: phoenix_ui_desktop::Shortcut) -> bool {
   if native_available() {
      return false;
   }
   let key = [shortcut.key.to_ascii_lowercase()];
   std::str::from_utf8(&key).is_ok_and(|key| {
      take(key, Modifiers {
         ctrl: shortcut.ctrl,
         shift: shortcut.shift,
         alt: shortcut.alt,
      }, false)
   })
}

#[derive(Clone, Copy)]
pub struct Modifiers {
   pub ctrl:  bool,
   pub shift: bool,
   pub alt:   bool,
}

/// Matches GPUI's key name without allocating or waiting for a plugin.
pub fn take(key: &str, mods: Modifiers, held: bool) -> bool {
   // A modifier pressed alone comes as a key of its own name.
   const MODIFIERS: [&str; 7] = ["control", "shift", "alt", "platform", "cmd", "super", "fn"];
   if !held && !MODIFIERS.iter().any(|name| key.eq_ignore_ascii_case(name)) {
      let recording = RECORDING.lock().unwrap_or_else(PoisonError::into_inner).take();
      if let Some(then) = recording {
         let pressed = Shortcut {
            key:   key.to_ascii_lowercase().into(),
            ctrl:  mods.ctrl,
            shift: mods.shift,
            alt:   mods.alt,
         };
         if then(&pressed) {
            return true;
         }
      }
   }
   let shortcut = KEYS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find(|(shortcut, _)| {
         shortcut.key.eq_ignore_ascii_case(key)
            && shortcut.ctrl == mods.ctrl
            && shortcut.shift == mods.shift
            && shortcut.alt == mods.alt
      })
      .map(|(shortcut, _)| shortcut.clone());
   shortcut.is_some_and(|shortcut| held || worker().send(shortcut).is_ok())
}

fn worker() -> &'static mpsc::Sender<Shortcut> {
   WORKER.get_or_init(|| {
      let (tx, rx) = mpsc::channel::<Shortcut>();
      let _ = std::thread::Builder::new()
         .name("sunbird-shortcuts".to_owned())
         .spawn(move || {
            while let Ok(shortcut) = rx.recv() {
               if let Some(engine) = phoenix_runtime::engine() {
                  crate::js::ui::run_shortcut(&engine, &shortcut);
               }
               let ids = WASM
                  .lock()
                  .unwrap_or_else(PoisonError::into_inner)
                  .iter()
                  .filter(|(_, held)| held == &shortcut)
                  .map(|(id, _)| *id)
                  .collect::<Vec<_>>();
               for id in ids {
                  phoenix_runtime::wasm_button_pressed(id);
               }
            }
         });
      tx
   })
}

/// Linux GPUI reads keys from libwayland-client and libxcb, both shared
/// libraries, so their event paths are hooked there and need no locator.
/// Keys are matched by evdev code, the physical key, as `X11` key codes are
/// evdev codes plus 8.
#[cfg(target_os = "linux")]
pub mod linux {
   use std::{
      ffi::{
         CStr,
         c_char,
         c_int,
         c_void,
      },
      ptr::{
         self,
         NonNull,
      },
      sync::{
         Mutex,
         MutexGuard,
         OnceLock,
         PoisonError,
         atomic::{
            AtomicPtr,
            AtomicU32,
            Ordering,
         },
      },
   };

   use phoenix_hook::Inline;
   use phoenix_ui_desktop::Shortcut;

   /// libwayland-client's `wl_dispatcher_func_t`, with `union wl_argument`
   /// read as the 8-byte words it is.
   type Dispatcher =
      unsafe extern "C" fn(*const c_void, *mut c_void, u32, *const c_void, *const u64) -> c_int;
   type AddDispatcher =
      unsafe extern "C" fn(*mut c_void, Dispatcher, *const c_void, *mut c_void) -> c_int;
   type GetClass = unsafe extern "C" fn(*mut c_void) -> *const c_char;
   type NextEvent = unsafe extern "C" fn(*mut c_void) -> *mut u8;

   /// The same bits in `X11` key state and in a Wayland keymap's modifier
   /// mask, whose first indices xkbcommon fixes as Shift, Lock, Control and
   /// Mod1 (Alt).
   const SHIFT: u32 = 1 << 0;
   const CONTROL: u32 = 1 << 2;
   const ALT: u32 = 1 << 3;
   const KEY_F1: u32 = 59;

   static ADD_DISPATCHER: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
   static POLL: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
   static WAIT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
   static GET_CLASS: OnceLock<GetClass> = OnceLock::new();
   static KEYBOARD: OnceLock<Dispatcher> = OnceLock::new();
   static MODIFIERS: AtomicU32 = AtomicU32::new(0);
   /// The evdev code of the taken key still held down, 0 for none.
   static HELD: AtomicU32 = AtomicU32::new(0);

   pub fn tap_modifiers() -> phoenix_runtime::TapModifiers {
      let state = MODIFIERS.load(Ordering::Relaxed);
      phoenix_runtime::TapModifiers {
         ctrl:  state & CONTROL != 0,
         shift: state & SHIFT != 0,
      }
   }

   /// Hooks both libraries before GPUI connects, loading libwayland-client
   /// early when it is installed. libxkbcommon-x11, which Discord links,
   /// always loads libxcb.
   pub fn install() {
      if let Some(xcb) = open(c"libxcb.so.1") {
         attach(xcb, c"xcb_poll_for_event", poll_detour as *const (), &POLL);
         attach(xcb, c"xcb_wait_for_event", wait_detour as *const (), &WAIT);
      }
      let Some(wayland) = open(c"libwayland-client.so.0") else {
         log::info!("shortcuts: no libwayland-client, X11 keys only");
         return;
      };
      // SAFETY: a live handle and a NUL-terminated name.
      let get_class = unsafe { libc::dlsym(wayland, c"wl_proxy_get_class".as_ptr()) };
      if get_class.is_null() {
         log::warn!("shortcuts: libwayland-client has no wl_proxy_get_class");
         return;
      }
      // SAFETY: `wl_proxy_get_class` has this signature.
      let _ = GET_CLASS.set(unsafe { std::mem::transmute::<*mut c_void, GetClass>(get_class) });
      attach(
         wayland,
         c"wl_proxy_add_dispatcher",
         add_dispatcher_detour as *const (),
         &ADD_DISPATCHER,
      );
   }

   fn open(name: &CStr) -> Option<*mut c_void> {
      // SAFETY: a NUL-terminated library name.
      let lib = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
      (!lib.is_null()).then_some(lib)
   }

   fn attach(lib: *mut c_void, name: &CStr, detour: *const (), slot: &'static AtomicPtr<c_void>) {
      // SAFETY: a live handle and a NUL-terminated name.
      let target = NonNull::new(unsafe { libc::dlsym(lib, name.as_ptr()) });
      let (Some(target), Some(detour)) = (target, NonNull::new(detour.cast_mut().cast())) else {
         log::warn!("shortcuts: {} not found", name.to_string_lossy());
         return;
      };
      // SAFETY: each detour has its target's C signature and reads the
      // original from `slot`, which sunhook fills before the jump.
      match unsafe { Inline::attach_into(target, detour, slot) } {
         Ok(_) => log::info!("shortcuts: hooked {}", name.to_string_lossy()),
         Err(err) => log::warn!("shortcuts: {}: {err}", name.to_string_lossy()),
      }
   }

   /// Whether Discord loses the key with evdev `code`. Releases and repeats of
   /// a taken key go with it, so GPUI never sees half a key.
   fn filter(code: u32, pressed: bool, mods: u32) -> bool {
      const ROWS: [(u32, &[u8]); 4] = [
         (2, b"1234567890"),
         (16, b"QWERTYUIOP"),
         (30, b"ASDFGHJKL"),
         (44, b"ZXCVBNM"),
      ];

      if !pressed {
         return HELD
            .compare_exchange(code, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok();
      }
      if HELD.load(Ordering::Relaxed) == code {
         return true;
      }
      // `HELD` drops F1's repeats and release along with the press.
      if code == KEY_F1 && phoenix_ui_desktop::f1_taken() {
         HELD.store(code, Ordering::Relaxed);
         return true;
      }
      let Some(key) = ROWS.iter().find_map(|&(first, keys)| {
         let at = usize::try_from(code.checked_sub(first)?).ok()?;
         keys.get(at).copied()
      }) else {
         return false;
      };
      let shortcut = Shortcut {
         key,
         ctrl: mods & CONTROL != 0,
         shift: mods & SHIFT != 0,
         alt: mods & ALT != 0,
      };
      let taken = if key == b'X' && shortcut.ctrl && shortcut.shift && !shortcut.alt {
         // Opening spawns a browser, which must not block GPUI's thread.
         std::thread::spawn(phoenix_ui_desktop::open_devtools);
         true
      } else {
         (shortcut.ctrl || shortcut.alt) && super::take_legacy(shortcut)
      };
      if taken {
         HELD.store(code, Ordering::Relaxed);
      }
      taken
   }

   /// Frees the key events [`filter`] takes and reads the next one.
   fn next_event(connection: *mut c_void, slot: &AtomicPtr<c_void>) -> *mut u8 {
      const KEY_PRESS: u8 = 2;
      const KEY_RELEASE: u8 = 3;
      const EVDEV: u32 = 8;

      // SAFETY: sunhook filled `slot` with the original before hooking.
      let next =
         unsafe { std::mem::transmute::<*mut c_void, NextEvent>(slot.load(Ordering::Acquire)) };
      loop {
         // SAFETY: forwards the caller's connection.
         let event = unsafe { next(connection) };
         if event.is_null() {
            return event;
         }
         // SAFETY: every xcb event is at least 32 bytes; a key event has its
         // key code at 1 and its `u16` modifier state at 28.
         let (kind, code, state) = unsafe {
            (
               *event & 0x7F,
               u32::from(*event.add(1)),
               u32::from(event.add(28).cast::<u16>().read_unaligned()),
            )
         };
         let key = matches!(kind, KEY_PRESS | KEY_RELEASE)
            && filter(code.wrapping_sub(EVDEV), kind == KEY_PRESS, state);
         // X11 button, motion and crossing events carry the same modifier
         // field.
         if matches!(kind, 4..=8) {
            MODIFIERS.store(state, Ordering::Relaxed);
         }
         if !key {
            // SAFETY: `event` is a live xcb event returned by `next`.
            unsafe { input::x11_event(event) };
            return event;
         }
         // SAFETY: xcb hands the caller each event to free.
         unsafe { libc::free(event.cast()) };
      }
   }

   unsafe extern "C" fn poll_detour(connection: *mut c_void) -> *mut u8 {
      next_event(connection, &POLL)
   }

   unsafe extern "C" fn wait_detour(connection: *mut c_void) -> *mut u8 {
      next_event(connection, &WAIT)
   }

   /// Puts [`keyboard_detour`] in front of wayland-backend's dispatcher on
   /// each `wl_keyboard`.
   unsafe extern "C" fn add_dispatcher_detour(
      proxy: *mut c_void,
      dispatcher: Dispatcher,
      implementation: *const c_void,
      data: *mut c_void,
   ) -> c_int {
      // SAFETY: sunhook filled the slot with the original before hooking.
      let original = unsafe {
         std::mem::transmute::<*mut c_void, AddDispatcher>(ADD_DISPATCHER.load(Ordering::Acquire))
      };
      let class = GET_CLASS.get().and_then(|get_class| {
         // SAFETY: `proxy` is live and has its interface from creation, whose
         // name is a static NUL-terminated string.
         unsafe {
            let class = get_class(proxy);
            (!class.is_null()).then(|| CStr::from_ptr(class))
         }
      });
      let dispatcher = match class {
         Some(class)
            if class == c"wl_keyboard"
               && ptr::fn_addr_eq(*KEYBOARD.get_or_init(|| dispatcher), dispatcher) =>
         {
            keyboard_detour
         },
         Some(class) => input::wayland_detour(class, dispatcher).unwrap_or(dispatcher),
         None => dispatcher,
      };
      // SAFETY: forwards the caller's arguments.
      unsafe { original(proxy, dispatcher, implementation, data) }
   }

   /// Tracks `wl_keyboard.modifiers` and which surface has focus, and drops
   /// `wl_keyboard.key` events that [`filter`] takes.
   unsafe extern "C" fn keyboard_detour(
      implementation: *const c_void,
      proxy: *mut c_void,
      opcode: u32,
      message: *const c_void,
      args: *const u64,
   ) -> c_int {
      const ENTER: u32 = 1;
      const LEAVE: u32 = 2;
      const KEY: u32 = 3;
      const MODIFIERS_EVENT: u32 = 4;

      // SAFETY: libwayland passes the event's arguments, `key(serial, time,
      // key, state)`, `enter(serial, surface, keys)` or `modifiers(serial,
      // depressed, latched, locked, group)`, each a word whose low half is
      // the `u32`.
      let word = |at: usize| unsafe { args.add(at).cast::<u32>().read() };
      match opcode {
         MODIFIERS_EVENT => MODIFIERS.store(word(1) | word(2), Ordering::Relaxed),
         // SAFETY: `enter(serial, surface, keys)`, whose surface is a word.
         ENTER => input::keyboard_focus(usize::try_from(unsafe { args.add(1).read() }).ok()),
         LEAVE => {
            MODIFIERS.store(0, Ordering::Relaxed);
            input::keyboard_focus(None);
         },
         KEY if filter(word(2), word(3) != 0, MODIFIERS.load(Ordering::Relaxed)) => {
            return 0;
         },
         _ => {},
      }
      let Some(dispatcher) = KEYBOARD.get() else {
         return 0;
      };
      // SAFETY: forwards the event to the dispatcher it was meant for.
      unsafe { dispatcher(implementation, proxy, opcode, message, args) }
   }

   /// Formats the last observed pointer, left-button, focus and scale for a
   /// Wayland surface (`wayland:<addr>`) or X11 window (`x11:<id>`), for
   /// `Api::query("window-input:...")`.
   pub fn query_window_input(target: &str) -> Option<String> {
      let window = if let Some(addr) = target.strip_prefix("wayland:") {
         input::Window::Wayland(addr.parse().ok()?)
      } else {
         let id = target.strip_prefix("x11:")?;
         input::Window::X11(id.parse().ok()?)
      };
      let read = input::read(window);
      let down = u8::from(read.down);
      let focused = u8::from(read.focused);
      let scale = read.scale;
      Some(match read.mouse {
         Some([x, y]) => format!("{x},{y},{down},{focused},{scale}"),
         None => format!("none,{down},{focused},{scale}"),
      })
   }

   /// Tracks pointer, focus and buffer scale across Discord's Linux windows
   /// from the Wayland and XCB hooks above.
   mod input {
      use super::{
         CStr,
         Dispatcher,
         Mutex,
         MutexGuard,
         OnceLock,
         PoisonError,
         c_int,
         c_void,
      };

      #[derive(Clone, Copy, PartialEq, Eq)]
      pub enum Window {
         Wayland(usize),
         X11(u32),
      }

      pub struct Input {
         pub mouse:   Option<[f32; 2]>,
         pub down:    bool,
         pub focused: bool,
         pub scale:   f32,
      }

      /// Windows remembered at once: the main one, and popups.
      const REMEMBERED: usize = 8;

      struct State {
         over:          Option<Window>,
         down:          bool,
         places:        Vec<(Window, [f32; 2])>,
         focus_seen:    bool,
         focus:         Option<Window>,
         fractional:    u32,
         buffer_scales: Vec<(usize, i32)>,
      }

      impl State {
         fn moved(&mut self, window: Window, at: [f32; 2]) {
            self.places.retain(|(known, _)| *known != window);
            if self.places.len() >= REMEMBERED {
               self.places.remove(0);
            }
            self.places.push((window, at));
         }

         const fn focused(&mut self, window: Option<Window>) {
            self.focus_seen = true;
            self.focus = window;
         }
      }

      static STATE: Mutex<State> = Mutex::new(State {
         over:          None,
         down:          false,
         places:        Vec::new(),
         focus_seen:    false,
         focus:         None,
         fractional:    0,
         buffer_scales: Vec::new(),
      });
      static DISPATCHER: OnceLock<Dispatcher> = OnceLock::new();

      fn state() -> MutexGuard<'static, State> {
         STATE.lock().unwrap_or_else(PoisonError::into_inner)
      }

      pub fn read(window: Window) -> Input {
         let state = state();
         let scale = match window {
            Window::Wayland(_) if state.fractional > 0 => {
               u16::try_from(state.fractional).map_or(1.0, |scale| f32::from(scale) / 120.0)
            },
            Window::Wayland(surface) => {
               state
                  .buffer_scales
                  .iter()
                  .find(|(known, _)| *known == surface)
                  .and_then(|(_, factor)| i16::try_from(*factor).ok())
                  .map_or(1.0, f32::from)
            },
            Window::X11(_) => 1.0,
         };
         let mouse = state
            .places
            .iter()
            .find(|(known, _)| *known == window)
            .map(|(_, [x, y])| [x * scale, y * scale]);
         Input {
            mouse,
            down: state.down && state.over == Some(window),
            focused: !state.focus_seen || state.focus == Some(window),
            scale,
         }
      }

      pub fn keyboard_focus(surface: Option<usize>) {
         state().focused(surface.filter(|surface| *surface != 0).map(Window::Wayland));
      }

      pub fn wayland_detour(class: &CStr, dispatcher: Dispatcher) -> Option<Dispatcher> {
         let detour: Dispatcher = match class.to_bytes() {
            b"wl_pointer" => pointer_detour,
            b"wl_surface" => surface_detour,
            b"wp_fractional_scale_v1" => fractional_detour,
            _ => return None,
         };
         std::ptr::fn_addr_eq(*DISPATCHER.get_or_init(|| dispatcher), dispatcher).then_some(detour)
      }

      #[expect(
         clippy::cast_precision_loss,
         reason = "surface coordinates are far below 2^24"
      )]
      fn fixed(word: u64) -> f32 {
         word_i32(word) as f32 / 256.0
      }

      #[expect(
         clippy::cast_possible_truncation,
         reason = "a 32-bit argument fills the word's low half"
      )]
      const fn word_i32(word: u64) -> i32 {
         (word as u32).cast_signed()
      }

      unsafe fn forward(
         implementation: *const c_void,
         proxy: *mut c_void,
         opcode: u32,
         message: *const c_void,
         args: *const u64,
      ) -> c_int {
         let Some(dispatcher) = DISPATCHER.get() else {
            return 0;
         };
         // SAFETY: forwarded from the caller.
         unsafe { dispatcher(implementation, proxy, opcode, message, args) }
      }

      unsafe extern "C" fn pointer_detour(
         implementation: *const c_void,
         proxy: *mut c_void,
         opcode: u32,
         message: *const c_void,
         args: *const u64,
      ) -> c_int {
         const ENTER: u32 = 0;
         const LEAVE: u32 = 1;
         const MOTION: u32 = 2;
         const BUTTON: u32 = 3;
         const BTN_LEFT: i32 = 0x110;

         // SAFETY: libwayland passes as many words as the event has arguments,
         // and each arm reads only those.
         let word = |at: usize| unsafe { args.add(at).read() };
         {
            let mut state = state();
            match opcode {
               ENTER => {
                  let surface = usize::try_from(word(1)).unwrap_or(0);
                  state.over = (surface != 0).then_some(Window::Wayland(surface));
                  state.down = false;
                  if let Some(window) = state.over {
                     state.moved(window, [fixed(word(2)), fixed(word(3))]);
                  }
               },
               LEAVE => {
                  state.over = None;
                  state.down = false;
               },
               MOTION => {
                  if let Some(window) = state.over {
                     state.moved(window, [fixed(word(1)), fixed(word(2))]);
                  }
               },
               BUTTON if word_i32(word(2)) == BTN_LEFT => state.down = word_i32(word(3)) == 1,
               _ => {},
            }
         }
         // SAFETY: forwarding the event to the dispatcher it was meant for.
         unsafe { forward(implementation, proxy, opcode, message, args) }
      }

      unsafe extern "C" fn surface_detour(
         implementation: *const c_void,
         proxy: *mut c_void,
         opcode: u32,
         message: *const c_void,
         args: *const u64,
      ) -> c_int {
         const PREFERRED_BUFFER_SCALE: u32 = 2;

         if opcode == PREFERRED_BUFFER_SCALE {
            // SAFETY: the event has one argument.
            let factor = word_i32(unsafe { args.read() });
            let surface = proxy.addr();
            let mut state = state();
            state.buffer_scales.retain(|(known, _)| *known != surface);
            if state.buffer_scales.len() >= REMEMBERED {
               state.buffer_scales.remove(0);
            }
            state.buffer_scales.push((surface, factor));
         }
         // SAFETY: forwarding the event to the dispatcher it was meant for.
         unsafe { forward(implementation, proxy, opcode, message, args) }
      }

      unsafe extern "C" fn fractional_detour(
         implementation: *const c_void,
         proxy: *mut c_void,
         opcode: u32,
         message: *const c_void,
         args: *const u64,
      ) -> c_int {
         const PREFERRED_SCALE: u32 = 0;

         if opcode == PREFERRED_SCALE {
            // SAFETY: the event has one argument.
            let scale = word_i32(unsafe { args.read() });
            state().fractional = u32::try_from(scale).unwrap_or(0);
         }
         // SAFETY: forwarding the event to the dispatcher it was meant for.
         unsafe { forward(implementation, proxy, opcode, message, args) }
      }

      /// # Safety
      ///
      /// `event` is an event xcb returned: 32 bytes, and for a generic event 4
      /// more for its full sequence and the 4-byte words its length counts.
      pub unsafe fn x11_event(event: *const u8) {
         const BUTTON_PRESS: u8 = 4;
         const BUTTON_RELEASE: u8 = 5;
         const MOTION: u8 = 6;
         const ENTER: u8 = 7;
         const LEAVE: u8 = 8;
         const FOCUS_IN: u8 = 9;
         const FOCUS_OUT: u8 = 10;
         const GENERIC: u8 = 35;
         const LEFT: u32 = 1;
         const NOTIFY_POINTER: u8 = 5;

         // SAFETY: forwarded from the caller; each kind below reads only within
         // its own size.
         let read_u8 = |at: usize| unsafe { *event.add(at) };
         // SAFETY: as above.
         let read_u16 = |at: usize| unsafe { event.add(at).cast::<u16>().read_unaligned() };
         // SAFETY: as above.
         let read_u32 = |at: usize| unsafe { event.add(at).cast::<u32>().read_unaligned() };
         let kind = read_u8(0) & 0x7F;
         let (ty, window, at, detail) = match kind {
            BUTTON_PRESS..=LEAVE => {
               let x = f32::from(read_u16(24).cast_signed());
               let y = f32::from(read_u16(26).cast_signed());
               (kind, read_u32(12), [x, y], u32::from(read_u8(1)))
            },
            FOCUS_IN | FOCUS_OUT => (kind, read_u32(4), [0.0; 2], u32::from(read_u8(1))),
            GENERIC if read_u32(4) >= 4 => {
               let ty = read_u16(8);
               let Ok(ty @ BUTTON_PRESS..=FOCUS_OUT) = u8::try_from(ty) else {
                  return;
               };
               let x = i16::try_from(read_u32(44).cast_signed() >> 16).map_or(0.0, f32::from);
               let y = i16::try_from(read_u32(48).cast_signed() >> 16).map_or(0.0, f32::from);
               let detail = if matches!(ty, FOCUS_IN | FOCUS_OUT) {
                  u32::from(read_u8(19))
               } else {
                  read_u32(16)
               };
               (ty, read_u32(24), [x, y], detail)
            },
            _ => return,
         };
         let window = Window::X11(window);
         let mut state = state();
         match ty {
            BUTTON_PRESS | BUTTON_RELEASE => {
               state.over = Some(window);
               state.moved(window, at);
               if detail == LEFT {
                  state.down = ty == BUTTON_PRESS;
               }
            },
            MOTION | ENTER => {
               state.over = Some(window);
               state.moved(window, at);
            },
            LEAVE if state.over == Some(window) => {
               state.over = None;
               state.down = false;
            },
            FOCUS_IN if detail != u32::from(NOTIFY_POINTER) => state.focused(Some(window)),
            FOCUS_OUT if detail != u32::from(NOTIFY_POINTER) && state.focus == Some(window) => {
               state.focused(None);
            },
            _ => {},
         }
      }
   }
}
