//! Opens Phoenix's client-access gate by hooking its evaluator to answer
//! `Some(true)`, for APKs whose host library was not patched on disk.
//!
//! The hook goes in from the loader's constructor, which runs before Android's
//! `dlopen` of the host returns, so no thread has evaluated the gate yet.
//! Finding the evaluator means indexing the host's code (about 300 ms on
//! arm64 and 700 ms on arm32), so its offset is saved per host build and
//! locator source in `gate.json`.

use std::{
   ffi::c_void,
   fs,
   path::Path,
   ptr::NonNull,
   sync::OnceLock,
};

use phoenix_hook::{
   Hook,
   Inline,
   image::Image,
};
use phoenix_sigs::{
   index::{
      Index,
      Isa,
   },
   locate::mobile,
};
use serde::{
   Deserialize,
   Serialize,
};

const FILE: &str = "gate.json";

static HOOK: OnceLock<Inline> = OnceLock::new();

#[derive(Serialize, Deserialize)]
struct Saved {
   key:    String,
   /// The evaluator's distance from the image's lowest segment.
   offset: usize,
}

/// Hooks the evaluator in `image`, reusing the offset saved in `home`.
pub fn open(image: &Image<'_>, home: &Path) {
   let Some(base) = image.segments.iter().map(|segment| segment.addr).min() else {
      return;
   };
   let key = image
      .build_id
      .as_ref()
      .map(|build| format!("{}:{build}", phoenix_sigs::SOURCE));
   let path = home.join(FILE);
   let saved = key.as_ref().and_then(|key| {
      fs::read(&path)
         .ok()
         .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
         .filter(|saved| saved.key == *key)
   });
   let evaluator = if let Some(saved) = saved {
      base + saved.offset
   } else {
      let started = std::time::Instant::now();
      let found = mobile::access_evaluator(&Index::new(image, Isa::HOST));
      log::info!("access gate: located in {:?}", started.elapsed());
      let evaluator = match found {
         Ok(evaluator) => evaluator,
         Err(err) => {
            log::error!("access gate: {err}");
            return;
         },
      };
      if let Some(key) = key {
         let saved = Saved {
            key,
            offset: evaluator - base,
         };
         let written = serde_json::to_vec(&saved)
            .map_err(|err| err.to_string())
            .and_then(|bytes| {
               fs::create_dir_all(home)
                  .and_then(|()| fs::write(&path, bytes))
                  .map_err(|err| err.to_string())
            });
         if let Err(err) = written {
            log::warn!("access gate: saving {}: {err}", path.display());
         }
      }
      evaluator
   };
   let executable = image
      .segments
      .iter()
      .any(|segment| segment.executable && segment.contains(evaluator));
   if !executable {
      log::error!("access gate: {evaluator:#x} is outside the host's code");
      return;
   }
   // ShadowHook picks ARM or Thumb by bit 0, and arm32 code here is Thumb.
   let thumb = usize::from(cfg!(target_arch = "arm"));
   let (Some(target), Some(detour)) = (
      NonNull::new((evaluator | thumb) as *mut c_void),
      NonNull::new(open_gate as *mut c_void),
   ) else {
      return;
   };
   // SAFETY: the locator found the evaluator's first instruction, no thread
   // can be inside it before the host library finishes loading, and the
   // detour returns the evaluator's `Option<bool>` in the same register.
   match unsafe { Inline::attach(target, detour) } {
      Ok(hook) => {
         let _ = HOOK.set(hook);
         log::info!("access gate: open");
      },
      Err(err) => log::error!("access gate: {err}"),
   }
}

/// `Some(true)` as the evaluator's `Option<bool>`, the byte its on-disk patch
/// returns.
const extern "C" fn open_gate() -> u8 {
   1
}
