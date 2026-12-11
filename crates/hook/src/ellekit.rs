//! `ElleKit` on jailbroken iOS, resolved at runtime so a device without it
//! fails the hook instead of the launch.

use std::{
   ffi::c_void,
   mem,
   ptr::{
      self,
      NonNull,
   },
   sync::OnceLock,
};

use crate::{
   Error,
   Hook,
};

/// `MSHookFunction(target, replacement, &original)` from `ElleKit`'s Substrate
/// API. Its trampoline replays the patched instruction, so the original keeps
/// the target's arguments.
type MsHookFunction = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void);

/// `MSHookMemory(target, code, size)`, which writes code with the right page
/// protection and cache flush.
type MsHookMemory = unsafe extern "C" fn(*mut c_void, *const u8, usize);

#[derive(Clone, Copy)]
struct Api {
   hook:   MsHookFunction,
   /// Puts the patched instruction back when `hook` returns no original.
   memory: Option<MsHookMemory>,
}

pub struct ElleKit {
   target:   usize,
   original: NonNull<c_void>,
}

// SAFETY: the fields are plain addresses, and `ElleKit` serializes its patching.
unsafe impl Send for ElleKit {}
// SAFETY: see the Send impl.
unsafe impl Sync for ElleKit {}

/// [`Api`] from the process, or from `ElleKit` at its rootless and rootful
/// paths. A failed lookup is not cached, since the library can load later.
fn api() -> Option<Api> {
   static API: OnceLock<Api> = OnceLock::new();
   if let Some(api) = API.get() {
      return Some(*api);
   }
   let api = resolve()?;
   let _ = API.set(api);
   Some(api)
}

fn resolve() -> Option<Api> {
   // The jailbreak injects `ElleKit` into apps, so it is usually loaded
   // already; opening it by path covers setups that only ship the library.
   // SAFETY: NUL-terminated names, and RTLD_DEFAULT searches loaded images.
   let (mut hook, mut memory) = unsafe {
      (
         libc::dlsym(libc::RTLD_DEFAULT, c"MSHookFunction".as_ptr()),
         libc::dlsym(libc::RTLD_DEFAULT, c"MSHookMemory".as_ptr()),
      )
   };
   for path in [
      c"/var/jb/usr/lib/libellekit.dylib",
      c"/usr/lib/libellekit.dylib",
   ] {
      if !hook.is_null() && !memory.is_null() {
         break;
      }
      // SAFETY: a NUL-terminated path; the handle stays open on purpose.
      let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) };
      if library.is_null() {
         continue;
      }
      if hook.is_null() {
         // SAFETY: a live handle and a NUL-terminated name.
         hook = unsafe { libc::dlsym(library, c"MSHookFunction".as_ptr()) };
      }
      if memory.is_null() {
         // SAFETY: as above.
         memory = unsafe { libc::dlsym(library, c"MSHookMemory".as_ptr()) };
      }
   }
   if hook.is_null() {
      return None;
   }
   // SAFETY: `ElleKit` exports the symbols with these signatures.
   Some(Api {
      hook:   unsafe { mem::transmute::<*mut c_void, MsHookFunction>(hook) },
      memory: if memory.is_null() {
         None
      } else {
         // SAFETY: as above.
         Some(unsafe { mem::transmute::<*mut c_void, MsHookMemory>(memory) })
      },
   })
}

impl Hook for ElleKit {
   unsafe fn attach(target: NonNull<c_void>, detour: NonNull<c_void>) -> Result<Self, Error> {
      let api = api().ok_or_else(|| Error::Init {
         backend: "ellekit",
         message: "MSHookFunction is not loaded, so this device is not jailbroken with ElleKit"
            .to_owned(),
      })?;
      let at = target.addr().get();
      // The instruction the hook overwrites, kept for the no-original path.
      // SAFETY: the caller says `at` starts a function, so its first word is readable.
      let first = unsafe { (at as *const [u8; 4]).read() };
      let mut original = ptr::null_mut();
      // SAFETY: forwarded from the caller, and the Substrate API has the same
      // contract.
      unsafe { (api.hook)(target.as_ptr(), detour.as_ptr(), &raw mut original) };
      let Some(original) = NonNull::new(original) else {
         if let Some(memory) = api.memory {
            // ElleKit can patch before it fails to build the original, and a
            // detour reading an empty slot is worse than no hook, so undo it.
            // SAFETY: no thread is inside the function (the caller's contract),
            // and `first` is what the patch replaced.
            unsafe { memory(target.as_ptr(), first.as_ptr(), first.len()) };
         }
         return Err(Error::Attach {
            backend: "ellekit",
            target:  at,
            message: "the hook was refused".to_owned(),
         });
      };
      Ok(Self {
         target: at,
         original,
      })
   }

   fn original(&self) -> NonNull<c_void> {
      self.original
   }

   unsafe fn detach(self) -> Result<(), Error> {
      // ElleKit's API has no unhook. Only plugin native hooks detach, and
      // they stay off on iOS until the prologue can be restored.
      Err(Error::Detach {
         backend: "ellekit",
         target:  self.target,
         message: "ElleKit cannot unhook".to_owned(),
      })
   }
}
