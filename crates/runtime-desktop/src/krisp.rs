//! Krisp on macOS. Discord loads Krisp only once its own bundle satisfies a
//! code requirement naming Discord's Developer ID, which the launcher's
//! ad-hoc signed copy fails with `errSecCSReqFailed`. Two images ask
//! Security.framework whether the host is signed, the main binary for its
//! updater's staged bundle and, since the Krisp host check moved into
//! `libdiscord_media_core.dylib`, the media core for Krisp itself, so both
//! import slots get the detour. The media core dlopen's after the loader
//! constructor runs, so its slot is swapped from dyld's image-added callback.

use std::{
   ffi::{
      CStr,
      OsStr,
      c_char,
      c_void,
   },
   os::unix::ffi::OsStrExt,
   path::{
      Path,
      PathBuf,
   },
   sync::{
      OnceLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::{
   Image,
   swap_words,
};

use crate::os::{
   DesktopOs,
   Os,
};

type CfRef = *const c_void;

/// `errSecCSReqFailed`: the code is validly signed but not by whom the
/// requirement names.
const REQ_FAILED: i32 = -67050;

/// The running app bundle, canonicalized.
static BUNDLE: OnceLock<PathBuf> = OnceLock::new();

/// Whether the media core's slot has been swapped, which happens once.
static MEDIA_CORE: AtomicBool = AtomicBool::new(false);

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
   fn SecStaticCodeCheckValidity(code: CfRef, flags: u32, requirement: CfRef) -> i32;
   fn SecCodeCopyPath(code: CfRef, flags: u32, path: *mut CfRef) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
   fn CFURLGetFileSystemRepresentation(url: CfRef, resolve: u8, buf: *mut u8, len: isize) -> u8;
   fn CFRelease(object: CfRef);
}

unsafe extern "C" {
   fn _dyld_register_func_for_add_image(added: extern "C" fn(*const c_void, isize));
   fn getsectiondata(
      header: *const c_void,
      segment: *const c_char,
      section: *const c_char,
      size: *mut libc::c_ulong,
   ) -> *mut u8;
}

/// Swaps both `SecStaticCodeCheckValidity` import slots, from
/// [`crate::prepare`], before Discord's threads run.
pub fn install(image: &Image<'static>) {
   let Some(bundle) = own_bundle() else {
      log::warn!("krisp: Discord isn't running from an app bundle, Krisp stays off");
      return;
   };
   let _ = BUNDLE.set(bundle);
   let header = Os::image_base(image);
   if header != 0 {
      hook_got(
         header as *const c_void,
         |slot| image.read_usize(slot),
         "Discord",
      );
   }
   // SAFETY: the callback lives as long as the process.
   unsafe { _dyld_register_func_for_add_image(media_core_added) };
}

/// Swaps the `SecStaticCodeCheckValidity` slot of the image at `header`, whose
/// `__DATA_CONST,__got` the callback or the main binary's `read_usize` reaches.
fn hook_got(header: *const c_void, read: impl Fn(usize) -> Option<usize>, label: &str) {
   let mut len: libc::c_ulong = 0;
   // SAFETY: `header` is the Mach-O header dyld mapped for the image, and the
   // names are NUL-terminated.
   let start = unsafe {
      getsectiondata(
         header,
         c"__DATA_CONST".as_ptr(),
         c"__got".as_ptr(),
         &raw mut len,
      )
   };
   if start.is_null() {
      log::warn!("krisp: {label} has no __got, its signature check stays");
      return;
   }
   let start = start.addr();
   let len = usize::try_from(len).unwrap_or(0);
   let target = SecStaticCodeCheckValidity as *const () as usize;
   let slots = (start..start + len)
      .step_by(size_of::<usize>())
      .filter(|&slot| read(slot) == Some(target))
      .map(|slot| (slot, check_validity as *const () as usize))
      .collect::<Vec<_>>();
   if slots.is_empty() {
      log::warn!("krisp: {label} doesn't import SecStaticCodeCheckValidity, Krisp stays off");
      return;
   }
   // SAFETY: import slots in {label}'s `__got`, swapped before its threads read
   // them, and the detour has the import's C signature.
   match unsafe { swap_words(&slots) } {
      Ok(_) => log::info!("krisp: hooked {label}'s code signature check"),
      Err(err) => log::warn!("krisp: {label} {err}"),
   }
}

/// dyld's image-added callback, which fires for the media core once it
/// dlopen's.
extern "C" fn media_core_added(header: *const c_void, _slide: isize) {
   let mut info = libc::Dl_info {
      dli_fname: std::ptr::null(),
      dli_fbase: std::ptr::null_mut(),
      dli_sname: std::ptr::null(),
      dli_saddr: std::ptr::null_mut(),
   };
   // SAFETY: `header` is the Mach-O header of an image dyld just added.
   if unsafe { libc::dladdr(header, &raw mut info) } == 0 || info.dli_fname.is_null() {
      return;
   }
   // SAFETY: dli_fname is NUL-terminated and lives as long as the image.
   let path = unsafe { CStr::from_ptr(info.dli_fname) };
   if !path.to_bytes().ends_with(b"/libdiscord_media_core.dylib")
      || MEDIA_CORE.swap(true, Ordering::AcqRel)
   {
      return;
   }
   hook_got(
      header,
      |slot| {
         // SAFETY: `slot` is inside the image's mapped `__got`.
         Some(unsafe { (slot as *const usize).read_unaligned() })
      },
      "media core",
   );
}

/// The `.app` holding this executable, as Discord's own check finds it.
fn own_bundle() -> Option<PathBuf> {
   let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
   let macos = exe.parent()?;
   let contents = macos.parent()?;
   (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents")
      .then(|| contents.parent().map(Path::to_path_buf))
      .flatten()
}

unsafe extern "C" fn check_validity(code: CfRef, flags: u32, requirement: CfRef) -> i32 {
   // SAFETY: Discord's own arguments to the real function, which this
   // library's import still reaches.
   let status = unsafe { SecStaticCodeCheckValidity(code, flags, requirement) };
   // SAFETY: `code` is the live `SecStaticCodeRef` Discord passed.
   if status == REQ_FAILED
      && BUNDLE
         .get()
         .is_some_and(|own| unsafe { path_of(code) }.as_ref() == Some(own))
   {
      log::info!("krisp: passing Discord's signature requirement for this bundle");
      return 0;
   }
   status
}

/// Where `code` lives on disk, canonicalized.
///
/// # Safety
///
/// `code` is a live `SecStaticCodeRef`.
unsafe fn path_of(code: CfRef) -> Option<PathBuf> {
   let mut url: CfRef = std::ptr::null();
   // SAFETY: the caller's live code object and a valid out pointer.
   if code.is_null() || unsafe { SecCodeCopyPath(code, 0, &raw mut url) } != 0 || url.is_null() {
      return None;
   }
   let mut buf = [0u8; libc::PATH_MAX as usize];
   // SAFETY: `url` is the URL SecCodeCopyPath returned, and `buf` holds
   // `buf.len()` bytes.
   let ok = unsafe {
      CFURLGetFileSystemRepresentation(url, 1, buf.as_mut_ptr(), buf.len().cast_signed())
   } != 0;
   // SAFETY: SecCodeCopyPath handed over one reference.
   unsafe { CFRelease(url) };
   let path = CStr::from_bytes_until_nul(&buf).ok().filter(|_| ok)?;
   Path::new(OsStr::from_bytes(path.to_bytes()))
      .canonicalize()
      .ok()
}
