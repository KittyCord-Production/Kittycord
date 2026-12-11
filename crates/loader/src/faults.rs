//! Logs native faults to logcat before passing them on. Discord's own crash
//! handler takes SIGSEGV ahead of Android's, so a fault otherwise leaves no
//! tombstone and no log line, only "status 11" in `dumpsys activity
//! exit-info`. ART's sigchain runs special handlers ahead of every
//! `sigaction` one, so libraries loaded later can't take the signal first.

use std::{
   ffi::{
      CStr,
      c_char,
      c_int,
      c_void,
   },
   fmt::Write,
   mem,
   ptr,
   sync::atomic::{
      AtomicBool,
      Ordering,
   },
};

use libc::{
   Dl_info,
   RTLD_DEFAULT,
   SIGBUS,
   SIGFPE,
   SIGILL,
   SIGSEGV,
   siginfo_t,
   sigset_t,
   ucontext_t,
};

const SIGNALS: [c_int; 4] = [SIGSEGV, SIGBUS, SIGILL, SIGFPE];
const ANDROID_LOG_FATAL: c_int = 7;

unsafe extern "C" {
   fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// Set while a fault is being logged, so a fault inside the logger goes
/// straight on to the next handler.
static HANDLING: AtomicBool = AtomicBool::new(false);

/// `SigchainAction` from ART's `sigchain.h`.
#[repr(C)]
struct SigchainAction {
   handler: unsafe extern "C" fn(c_int, *mut siginfo_t, *mut c_void) -> bool,
   mask:    sigset_t,
   flags:   u64,
}

/// A line built without allocating, since the heap may be what broke.
struct Line {
   bytes: [u8; 512],
   len:   usize,
}

impl Line {
   const fn new() -> Self {
      Self {
         bytes: [0; 512],
         len:   0,
      }
   }

   fn emit(&mut self) {
      let end = self.len.min(self.bytes.len() - 1);
      self.bytes[end] = 0;
      // SAFETY: `bytes` is NUL-terminated at `end` and both strings live
      // through the call.
      unsafe {
         __android_log_write(
            ANDROID_LOG_FATAL,
            c"phoenix".as_ptr(),
            self.bytes.as_ptr().cast(),
         );
      }
      self.len = 0;
   }
}

impl Write for Line {
   fn write_str(&mut self, text: &str) -> std::fmt::Result {
      let room = self.bytes.len() - 1 - self.len;
      let take = text.len().min(room);
      self.bytes[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
      self.len += take;
      Ok(())
   }
}

/// `address` as `module+offset (symbol)`, as far as `dladdr` knows it.
/// False when no module holds it.
fn describe(line: &mut Line, label: &str, address: usize) -> bool {
   let _ = write!(line, "fault: {label} {address:#x}");
   // SAFETY: an all-zero `Dl_info` is valid, and `dladdr` only fills it.
   let mut info = unsafe { mem::zeroed::<Dl_info>() };
   // SAFETY: `dladdr` reads no memory at `address`, it looks it up.
   let known = unsafe { libc::dladdr(address as *const c_void, &raw mut info) } != 0;
   if known {
      if !info.dli_fname.is_null() {
         // SAFETY: the loader keeps module names NUL-terminated and alive.
         let name = unsafe { CStr::from_ptr(info.dli_fname) }.to_string_lossy();
         let module = name.rsplit('/').next().unwrap_or(&name);
         let offset = address.wrapping_sub(info.dli_fbase as usize);
         let _ = write!(line, " {module}+{offset:#x}");
      }
      if !info.dli_sname.is_null() {
         // SAFETY: as above, for symbol names.
         let symbol = unsafe { CStr::from_ptr(info.dli_sname) }.to_string_lossy();
         let _ = write!(line, " ({symbol})");
      }
   }
   line.emit();
   known
}

/// The fault's pc, lr, and return addresses up the frame-pointer chain.
#[cfg(target_arch = "aarch64")]
#[expect(
   clippy::cast_possible_truncation,
   reason = "usize is 64 bits on aarch64"
)]
const fn registers(context: &ucontext_t) -> (usize, usize, usize, usize) {
   let mcontext = &context.uc_mcontext;
   (
      mcontext.pc as usize,
      mcontext.regs[30] as usize,
      mcontext.regs[29] as usize,
      mcontext.sp as usize,
   )
}

#[cfg(target_arch = "arm")]
const fn registers(context: &ucontext_t) -> (usize, usize, usize, usize) {
   let mcontext = &context.uc_mcontext;
   (
      mcontext.arm_pc as usize,
      mcontext.arm_lr as usize,
      mcontext.arm_fp as usize,
      mcontext.arm_sp as usize,
   )
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
const fn registers(_context: &ucontext_t) -> (usize, usize, usize, usize) {
   (0, 0, 0, 0)
}

/// Logs the fault and returns false, so sigchain passes it on.
unsafe extern "C" fn handle(signal: c_int, info: *mut siginfo_t, context: *mut c_void) -> bool {
   let again = HANDLING.swap(true, Ordering::AcqRel);
   let mut line = Line::new();
   // SAFETY: the kernel passes a valid `siginfo_t`.
   let (code, address) = unsafe { ((*info).si_code, (*info).si_addr() as usize) };
   // SAFETY: gettid has no preconditions.
   let thread = unsafe { libc::gettid() };
   let _ = write!(
      line,
      "fault: signal {signal} code {code} at {address:#x} on tid {thread}{}",
      if again {
         " (inside the fault logger)"
      } else {
         ""
      }
   );
   line.emit();
   // SAFETY: sigchain passes the `ucontext_t` the kernel gave it.
   let (pc, lr, mut frame, sp) = registers(unsafe { &*context.cast::<ucontext_t>() });
   if again {
      let _ = write!(line, "fault: pc {pc:#x} lr {lr:#x} sp {sp:#x}");
      line.emit();
      return false;
   }
   describe(&mut line, "pc", pc);
   describe(&mut line, "lr", lr);
   // Frame records are [previous frame, return address], each above the last
   // on the stack.
   for _ in 0..16 {
      if frame < sp || frame % mem::align_of::<usize>() != 0 {
         break;
      }
      // SAFETY: `frame` is aligned and above the faulting sp; a bad chain
      // faults again, which the `again` path passes on.
      let (previous, ret) = unsafe {
         (
            ptr::read(frame as *const usize),
            ptr::read((frame + mem::size_of::<usize>()) as *const usize),
         )
      };
      if ret == 0 || !describe(&mut line, "frame", ret) {
         break;
      }
      if previous <= frame || previous - frame > 1 << 20 {
         break;
      }
      frame = previous;
   }
   HANDLING.store(false, Ordering::Release);
   false
}

/// Registers the logger with ART's sigchain for each fault signal.
pub fn install() {
   // SAFETY: looking up a symbol by a NUL-terminated name.
   let add = unsafe { libc::dlsym(RTLD_DEFAULT, c"AddSpecialSignalHandlerFn".as_ptr()) };
   if add.is_null() {
      log::warn!("faults: no AddSpecialSignalHandlerFn, faults go unlogged");
      return;
   }
   // SAFETY: the symbol is `void AddSpecialSignalHandlerFn(int,
   // SigchainAction*)`.
   let add: unsafe extern "C" fn(c_int, *mut SigchainAction) = unsafe { mem::transmute(add) };
   for signal in SIGNALS {
      let mut action = SigchainAction {
         handler: handle,
         // SAFETY: an empty set is all zeroes.
         mask:    unsafe { mem::zeroed() },
         flags:   0,
      };
      // SAFETY: sigchain copies the action before returning.
      unsafe { add(signal, &raw mut action) };
   }
}
