//! Same-directory replacement for runtime JSON files.

use std::{
   fs::{
      self,
      OpenOptions,
   },
   io::{
      self,
      ErrorKind,
      Write as _,
   },
   path::Path,
   sync::atomic::{
      AtomicU64,
      Ordering,
   },
};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Keep the old file until a complete replacement has been written and synced.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
   match fs::read(path) {
      Ok(old) if old == bytes => return Ok(()),
      Ok(_) => {},
      Err(err) if err.kind() == ErrorKind::NotFound => {},
      Err(err) => return Err(err),
   }
   replace(path, bytes)
}

pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
   if let Some(parent) = path.parent() {
      fs::create_dir_all(parent)?;
   }
   let (tmp, mut file) = loop {
      let id = NEXT.fetch_add(1, Ordering::Relaxed);
      let tmp = path.with_file_name(format!(".sunbird-{}-{id}.tmp", std::process::id()));
      let mut options = OpenOptions::new();
      options.write(true).create_new(true);
      #[cfg(unix)]
      {
         use std::os::unix::fs::OpenOptionsExt as _;
         options.mode(0o600);
      }
      match options.open(&tmp) {
         Ok(file) => break (tmp, file),
         Err(err) if err.kind() == ErrorKind::AlreadyExists => {},
         Err(err) => return Err(err),
      }
   };
   let result = file.write_all(bytes).and_then(|()| file.sync_all());
   drop(file);
   let result = result.and_then(|()| fs::rename(&tmp, path));
   if result.is_err() {
      let _ = fs::remove_file(&tmp);
   }
   result
}
