//! Helpers for keeping locator results across starts, shared by the desktop
//! and mobile caches.

use std::{
   fs,
   io,
   ops::Range,
   path::Path,
   time::UNIX_EPOCH,
};

use phoenix_hook::image::Image;
use serde::Serialize;
use serde_json::Value;

/// `path` with its size and modification time, which every install changes.
#[must_use]
pub fn stamp(path: &str) -> Option<String> {
   let meta = fs::metadata(path).ok()?;
   let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
   Some(format!("{path}:{}:{}", meta.len(), modified.as_nanos()))
}

/// Writes `value` as JSON aside and moves it over `path`, so a crash
/// mid-write never leaves half a file.
///
/// # Errors
///
/// When the directory, the file or the move fails.
pub fn save(path: &Path, value: &impl Serialize) -> io::Result<()> {
   let tmp = path.with_extension("json.tmp");
   if let Some(dir) = path.parent() {
      fs::create_dir_all(dir)?;
   }
   fs::write(&tmp, serde_json::to_vec(value)?)?;
   fs::rename(&tmp, path)
}

/// The image's address range.
#[must_use]
pub fn span(image: &Image<'_>) -> Option<(u64, u64)> {
   let base = image.segments.iter().map(|segment| segment.addr).min()?;
   let end = image
      .segments
      .iter()
      .map(|segment| segment.addr + segment.bytes.len())
      .max()?;
   Some((u64::try_from(base).ok()?, u64::try_from(end).ok()?))
}

/// Moves every number in `value` that lies inside `old` by `moved`: the saved
/// addresses. Offsets and sizes are far smaller than any image address, so
/// none of them falls inside.
pub fn rebase(value: &mut Value, old: Range<u64>, moved: u64) {
   match value {
      Value::Number(number) => {
         if let Some(addr) = number.as_u64()
            && old.contains(&addr)
         {
            *number = addr.wrapping_add(moved).into();
         }
      },
      Value::Array(items) => {
         for item in items {
            rebase(item, old.clone(), moved);
         }
      },
      Value::Object(fields) => {
         for field in fields.values_mut() {
            rebase(field, old.clone(), moved);
         }
      },
      Value::Null | Value::Bool(_) | Value::String(_) => {},
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn rebase_moves_only_addresses() {
      let mut value = serde_json::json!({
         "Ok": { "func": 0x1_4000_1000_u64, "offset": 0x88, "list": [0x1_4000_2000_u64, 3] }
      });
      rebase(&mut value, 0x1_4000_0000..0x1_5000_0000, 0x10_0000);
      assert_eq!(
         value,
         serde_json::json!({
            "Ok": { "func": 0x1_4010_1000_u64, "offset": 0x88, "list": [0x1_4010_2000_u64, 3] }
         })
      );
   }
}
