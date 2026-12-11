//! `phoenix.storage`, a JSON object per plugin on disk, and `phoenix.stores`,
//! read-only SQL over Phoenix's cache.

use std::{
   fs,
   io::ErrorKind,
   path::Path,
};

use rquickjs::{
   Ctx,
   Exception,
   Function,
   Object,
   Value,
   function::Rest,
};

use crate::{
   atomic_file,
   io_error,
   js::{
      background::{
         Settlement,
         in_background,
      },
      state,
      throw,
   },
   store,
};

/// A JSON object per plugin, loaded once and rewritten on every change.
pub fn storage<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let path = state().storage_path(plugin);
   let text = match fs::read_to_string(&path) {
      Ok(text) => text,
      Err(err) if err.kind() == ErrorKind::NotFound => "{}".to_owned(),
      Err(err) => return Err(throw(ctx, &io_error(&path)(err))),
   };
   let store = ctx.json_parse(text)?.into_object().ok_or_else(|| {
      Exception::throw_type(ctx, &format!("{} is not a JSON object", path.display()))
   })?;

   let storage = Object::new(ctx.clone())?;
   let read = store.clone();
   storage.set(
      "get",
      Function::new(ctx.clone(), move |key: String| {
         read.get::<_, Value<'js>>(key)
      })?,
   )?;
   let (write, file) = (store.clone(), path.clone());
   storage.set(
      "set",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, key: String, value: Value<'js>| {
            let previous = write.get::<_, Value<'js>>(key.as_str())?;
            let existed = write.contains_key(key.as_str())?;
            write.set(key.as_str(), value)?;
            if let Err(err) = persist(&ctx, &write, &file) {
               if existed {
                  write.set(key.as_str(), previous)?;
               } else {
                  write.remove(key.as_str())?;
               }
               return Err(err);
            }
            Ok(())
         },
      )?,
   )?;
   let (write, file) = (store.clone(), path);
   storage.set(
      "delete",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| {
         if !write.contains_key(key.as_str())? {
            return Ok(());
         }
         let previous = write.get::<_, Value<'js>>(key.as_str())?;
         write.remove(key.as_str())?;
         if let Err(err) = persist(&ctx, &write, &file) {
            write.set(key.as_str(), previous)?;
            return Err(err);
         }
         Ok(())
      })?,
   )?;
   storage.set(
      "keys",
      Function::new(ctx.clone(), move || {
         store.keys::<String>().collect::<rquickjs::Result<Vec<_>>>()
      })?,
   )?;
   Ok(storage)
}

fn persist<'js>(ctx: &Ctx<'js>, store: &Object<'js>, path: &Path) -> rquickjs::Result<()> {
   let json = ctx
      .json_stringify(store.clone())?
      .ok_or_else(|| Exception::throw_type(ctx, "storage must serialize to JSON"))?
      .to_string()?;
   atomic_file::write_if_changed(path, json.as_bytes())
      .map_err(|err| throw(ctx, &io_error(path)(err)))
}

/// `phoenix.stores`, read-only SQL over Phoenix's cache.
pub fn stores_object<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let stores = Object::new(ctx.clone())?;
   let owner = plugin.to_owned();
   stores.set(
      "sql",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, sql: String, args: Rest<Value<'js>>| {
            let args = args
               .0
               .into_iter()
               .map(|arg| {
                  if let Some(text) = arg.as_string() {
                     return text.to_string();
                  }
                  ctx.json_stringify(arg)?
                     .map_or_else(|| Ok("null".to_owned()), |json| json.to_string())
               })
               .collect::<rquickjs::Result<Vec<String>>>()?;
            let files = state().files_dir();
            in_background(&ctx, &owner, move || {
               Settlement::Rows(
                  store::database(&files).and_then(|db| store::query(&db, &sql, &args)),
               )
            })
         },
      )?,
   )?;
   Ok(stores)
}
