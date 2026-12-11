//! What the emoji, staff and viewer star locators found on this host library,
//! kept in the phoenix home so later starts skip indexing it. The index holds
//! tens of MB, and building it held up startup by about 450 ms on a 358202
//! phone, since the main thread waits on it in the loader's constructor.
//!
//! The results are keyed to the stamp of the file the library is mapped from:
//! the library and the loader (with these locators) both ship in that APK, so
//! every install locates again. Addresses are saved with the library's base and
//! moved to the new one on load, since ASLR picks a fresh base each start.

use std::{
   fs,
   path::PathBuf,
   sync::{
      Arc,
      Mutex,
      MutexGuard,
      PoisonError,
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::located::{
   rebase,
   span,
   stamp,
};
use phoenix_sigs::{
   Found,
   index::{
      Index,
      Isa,
   },
};
use serde::{
   Deserialize,
   Serialize,
   de::DeserializeOwned,
};
use serde_json::{
   Map,
   Value,
};

const FILE: &str = "locators.json";
/// The startup locators that free the shared index once they have run: emoji
/// and staff on Android, emoji only on iOS, which does not hook staff. The
/// viewer star is located later, on demand.
const STARTUP: usize = if cfg!(target_os = "ios") { 1 } else { 2 };

/// The saved results, as `locators.json` holds them.
#[derive(Serialize, Deserialize)]
struct Saved {
   key:     String,
   /// The library's address range the addresses were found in.
   base:    u64,
   end:     u64,
   results: Map<String, Value>,
}

struct Cache {
   path:    PathBuf,
   saved:   Saved,
   changed: bool,
}

enum Disk {
   Unread,
   Loaded(Cache),
   /// Never cached: the library has no build ID or file to key on, or
   /// phoenix has not started.
   Off,
}

struct Shared {
   /// Built by the first locator the cache misses, and freed once the startup
   /// locators have run.
   index:  Option<Arc<Index<'static>>>,
   done:   usize,
   reused: usize,
   disk:   Disk,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
   index:  None,
   done:   0,
   reused: 0,
   disk:   Disk::Unread,
});

fn shared() -> MutexGuard<'static, Shared> {
   SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `locate` finds in `image`, saved under `name`: the saved result for
/// this library when there is one, else `locate`'s on the shared index (or a
/// temporary one once startup has freed it), which is saved for the next
/// start. A miss is saved too. `startup` marks the emoji and staff locators.
pub fn get<T: Serialize + DeserializeOwned>(
   name: &'static str,
   image: &'static Image<'static>,
   startup: bool,
   locate: impl FnOnce(&Index<'static>) -> Found<T>,
) -> Found<T> {
   let saved = {
      let mut shared = shared();
      if matches!(shared.disk, Disk::Unread) {
         shared.disk = load(image).map_or(Disk::Off, Disk::Loaded);
      }
      let saved = match &shared.disk {
         Disk::Loaded(cache) => {
            cache
               .saved
               .results
               .get(name)
               .and_then(|value| serde_json::from_value::<Found<T>>(value.clone()).ok())
         },
         Disk::Unread | Disk::Off => None,
      };
      shared.reused += usize::from(startup && saved.is_some());
      saved
   };
   let found = saved.unwrap_or_else(|| {
      let index = {
         let mut shared = shared();
         if shared.done < STARTUP {
            Arc::clone(
               shared
                  .index
                  .get_or_insert_with(|| Arc::new(Index::new(image, Isa::HOST))),
            )
         } else {
            Arc::new(Index::new(image, Isa::HOST))
         }
      };
      let found = locate(&index);
      if let Disk::Loaded(cache) = &mut shared().disk
         && let Ok(value) = serde_json::to_value(&found)
      {
         cache.saved.results.insert(name.to_owned(), value);
         cache.changed = true;
      }
      found
   });
   let mut shared = shared();
   if startup {
      shared.done += 1;
      if shared.done == STARTUP {
         shared.index = None;
         log::info!("locators: {} of {STARTUP} reused at startup", shared.reused);
      }
   }
   if shared.done >= STARTUP
      && let Disk::Loaded(cache) = &mut shared.disk
      && cache.changed
   {
      cache.changed = false;
      if let Err(err) = phoenix_runtime::located::save(&cache.path, &cache.saved) {
         log::warn!("locators: could not save {}: {err}", cache.path.display());
      }
   }
   drop(shared);
   found
}

/// What was saved for `image`, moved to its base, or an empty cache when
/// nothing usable was.
fn load(image: &Image<'_>) -> Option<Cache> {
   let home = &phoenix_runtime::state()?.home;
   let (base, end) = span(image)?;
   // An APK path ends `.apk!/lib/<abi>/<name>.so`.
   let key = stamp(
      image
         .path
         .split_once("!/")
         .map_or(&*image.path, |(apk, _)| apk),
   )?;
   let path = home.join(FILE);
   let results = fs::read(&path)
      .ok()
      .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
      .filter(|saved| saved.key == key)
      .map_or_else(Map::new, |mut saved| {
         let moved = base.wrapping_sub(saved.base);
         for value in saved.results.values_mut() {
            rebase(value, saved.base..saved.end, moved);
         }
         saved.results
      });
   Some(Cache {
      path,
      saved: Saved {
         key,
         base,
         end,
         results,
      },
      changed: false,
   })
}
