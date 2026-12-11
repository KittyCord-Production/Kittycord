use std::{
   cell::Cell,
   collections::HashSet,
   ffi::c_void,
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      PoisonError,
      RwLock,
      mpsc,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   Decoration,
   store,
};
use phoenix_sigs::locate::dm_header;

use crate::{
   cache::{
      BoundedCache,
      batch,
   },
   members::MIN_SNOWFLAKE,
   settings::{
      TranslateFn,
      Untranslated,
   },
};

type StatusFn = unsafe extern "C" fn(*mut c_void, u64) -> u8;

const STAFF: u8 = 0;
const HIDDEN: u8 = 2;
const MAX_CHANNELS: usize = 1024;
const MAX_LABELS: usize = 64;
const MAX_LABEL_LEN: usize = 64;
const KEY: &str = "DM_HEADER_TEAM_TAG";
const HASH_BASE: u64 = 0x444D_5441_4700_0000;

static STATUS: OnceLock<StatusFn> = OnceLock::new();
static TRANSLATE: OnceLock<TranslateFn> = OnceLock::new();
static LABELS: LazyLock<RwLock<BoundedCache<Option<&'static str>>>> =
   LazyLock::new(|| RwLock::new(BoundedCache::new(MAX_CHANNELS)));
static WORKER: OnceLock<mpsc::Sender<u64>> = OnceLock::new();
static KEPT: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);

std::thread_local! {
   static LABEL: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::get("dm_header::dm_staff_tag", || {
      dm_header::dm_staff_tag(ix)
   }) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("dm tag: {err}, skipping");
         return;
      },
   };
   let Some(translate) = (unsafe {
      crate::hook_call::<TranslateFn>(
         image,
         found.staff_text,
         text_detour as *const () as usize,
         "dm tag: staff text hook failed",
      )
   }) else {
      return;
   };
   let _ = TRANSLATE.set(translate);
   let Some(status) = (unsafe {
      crate::hook_call::<StatusFn>(
         image,
         found.status_site,
         status_detour as *const () as usize,
         "dm tag: status hook failed",
      )
   }) else {
      return;
   };
   let _ = STATUS.set(status);
   log::info!(
      "dm tag: hooked the status @ {:#x} and the staff text @ {:#x}",
      found.status_site,
      found.staff_text
   );
}

pub fn redecorate() {
   if let Ok(mut labels) = LABELS.write() {
      labels.clear();
   }
   crate::accessories::invalidate_discord_windows();
}

fn active() -> bool {
   phoenix_runtime::wasm_decorates(Decoration::DmHeader)
}

unsafe extern "C" fn status_detour(state: *mut c_void, channel: u64) -> u8 {
   let Some(status) = STATUS.get() else {
      return HIDDEN;
   };
   let shown = unsafe { status(state, channel) };
   LABEL.set(None);
   if channel < MIN_SNOWFLAKE || !active() {
      return shown;
   }
   match std::panic::catch_unwind(|| label_for(channel)) {
      Ok(Some(label)) => {
         LABEL.set(Some(label));
         STAFF
      },
      _ => shown,
   }
}

unsafe extern "C" fn text_detour(
   sret: *mut c_void,
   key: *const u8,
   key_len: usize,
   hash: u64,
   default: *const Untranslated,
) -> *mut c_void {
   let Some(translate) = TRANSLATE.get() else {
      return sret;
   };
   let Some(label) = LABEL.take() else {
      return unsafe { translate(sret, key, key_len, hash, default) };
   };
   let text = Untranslated {
      text: label.as_ptr(),
      len:  label.len(),
      one:  1,
      zero: 0,
   };
   unsafe { translate(sret, KEY.as_ptr(), KEY.len(), label_hash(label), &raw const text) }
}

fn label_hash(label: &str) -> u64 {
   let fnv = label.bytes().fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
      (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
   });
   HASH_BASE ^ (fnv & 0xFFFF_FFFF)
}

fn label_for(channel: u64) -> Option<&'static str> {
   if let Some(&label) = LABELS.read().ok()?.get(channel) {
      return label;
   }
   let queue = LABELS.write().is_ok_and(|mut labels| {
      if labels.contains_key(channel) {
         return false;
      }
      labels.insert(channel, None);
      true
   });
   if queue {
      let _ = worker().send(channel);
   }
   None
}

fn worker() -> &'static mpsc::Sender<u64> {
   WORKER.get_or_init(|| {
      let (tx, rx) = mpsc::channel::<u64>();
      let _ = std::thread::Builder::new()
         .name("sunbird-dm-tag".to_owned())
         .spawn(move || {
            while let Ok(first) = rx.recv() {
               let mut found = false;
               for channel in batch(first, &rx) {
                  let Some(revision) = LABELS
                     .read()
                     .ok()
                     .and_then(|labels| labels.revision(channel))
                  else {
                     continue;
                  };
                  let Some(label) = recipient(channel).and_then(label_of) else {
                     continue;
                  };
                  found |= LABELS.write().is_ok_and(|mut labels| {
                     labels.replace_at(channel, revision, Some(label)).is_some()
                  });
               }
               if found {
                  crate::accessories::invalidate_discord_windows();
               }
            }
         });
      tx
   })
}

fn recipient(channel: u64) -> Option<u64> {
   #[derive(serde::Deserialize)]
   struct Channel {
      #[serde(rename = "type")]
      kind:          u8,
      recipient_ids: Vec<String>,
   }
   let state = phoenix_runtime::state()?;
   let database = store::database(&state.files_dir()).ok()?;
   let rows = store::query(&database, "SELECT v FROM channels WHERE k = ?", &[format!(
      "00000000000000000000:{channel:020}"
   )])
   .ok()?;
   let channel = serde_json::from_str::<Channel>(rows.first("v")?.text()?).ok()?;
   let [user] = <[String; 1]>::try_from(channel.recipient_ids).ok()?;
   if channel.kind != 1 {
      return None;
   }
   user.parse().ok()
}

fn label_of(user: u64) -> Option<&'static str> {
   let rendered = phoenix_runtime::wasm_decorate(Decoration::DmHeader, user);
   let text = rendered
      .iter()
      .flat_map(|rendered| &rendered.pieces)
      .map(|piece| piece.text.trim())
      .find(|text| !text.is_empty())?;
   keep(&text[..text.floor_char_boundary(MAX_LABEL_LEN)])
}

fn keep(label: &str) -> Option<&'static str> {
   let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(&known) = kept.get(label) {
      return Some(known);
   }
   if kept.len() >= MAX_LABELS {
      return None;
   }
   let leaked: &'static str = Box::leak(label.into());
   kept.insert(leaked);
   drop(kept);
   Some(leaked)
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn labels_hash_apart_and_stay_kept() {
      assert_ne!(label_hash("Kittycord Dev"), label_hash("Kittycord Staff"));
      assert_eq!(label_hash("Kittycord Dev") >> 32, HASH_BASE >> 32);
      let first = keep("Kittycord Helper");
      assert_eq!(first, keep("Kittycord Helper"));
      assert_eq!(first.map(str::as_ptr), keep("Kittycord Helper").map(str::as_ptr));
   }
}
