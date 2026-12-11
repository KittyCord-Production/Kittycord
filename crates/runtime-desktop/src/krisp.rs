//! Krisp on macOS. Discord loads Krisp only once its own bundle satisfies a
//! code requirement naming Discord's Developer ID, which the launcher's
//! ad-hoc signed copy fails with `errSecCSReqFailed`. Discord's image calls
//! `SecStaticCodeCheckValidity` through one import slot, shared by the Krisp
//! check and the updater's check of a staged update, so the detour lets only
//! the running bundle through and a staged update is still held to Discord's
//! signature.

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
   sync::OnceLock,
};

use phoenix_hook::image::Image;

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
   fn getsectiondata(
      header: *const c_void,
      segment: *const c_char,
      section: *const c_char,
      size: *mut libc::c_ulong,
   ) -> *mut u8;
}

/// Swaps Discord's `SecStaticCodeCheckValidity` import from
/// [`crate::prepare`], before Discord's threads run.
pub fn install(image: &Image<'static>) {
   let Some(bundle) = own_bundle() else {
      log::warn!("krisp: Discord isn't running from an app bundle, Krisp stays off");
      return;
   };
   let _ = BUNDLE.set(bundle);
   let target = SecStaticCodeCheckValidity as *const () as usize;
   let slots = got(image)
      .into_iter()
      .flat_map(|(start, len)| (start..start + len).step_by(size_of::<usize>()))
      .filter(|&slot| image.read_usize(slot) == Some(target))
      .map(|slot| (slot, check_validity as *const () as usize))
      .collect::<Vec<_>>();
   if slots.is_empty() {
      log::warn!("krisp: Discord doesn't import SecStaticCodeCheckValidity, Krisp stays off");
      return;
   }
   // SAFETY: import slots in Discord's `__got`, swapped before Discord's
   // threads run; the detour has the import's C signature.
   match unsafe { image.swap_words(&slots) } {
      Ok(_) => log::info!("krisp: hooked Discord's code signature check"),
      Err(err) => log::warn!("krisp: {err}"),
   }
}

/// Discord's `__DATA_CONST,__got` as `(start, len)`.
fn got(image: &Image<'_>) -> Option<(usize, usize)> {
   let header = Os::image_base(image);
   if header == 0 {
      return None;
   }
   let mut len: libc::c_ulong = 0;
   // SAFETY: `header` is the Mach-O header dyld mapped for `image`, and the
   // names are NUL-terminated.
   let start = unsafe {
      getsectiondata(
         header as *const c_void,
         c"__DATA_CONST".as_ptr(),
         c"__got".as_ptr(),
         &raw mut len,
      )
   };
   (!start.is_null()).then(|| (start.addr(), usize::try_from(len).unwrap_or(0)))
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
