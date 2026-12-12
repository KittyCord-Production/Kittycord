//! `phoenix.themes` on mobile, with the names and shapes desktop's has.

use rquickjs::{
   Array,
   Ctx,
   Exception,
   Function,
   Object,
};

use crate::themes::{
   self,
   looks::{
      self,
      Owner,
   },
};

pub fn object<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let object = Object::new(ctx.clone())?;
   object.set("supported", Function::new(ctx.clone(), themes::supported)?)?;
   object.set(
      "list",
      Function::new(
         ctx.clone(),
         |ctx: Ctx<'js>| -> rquickjs::Result<Array<'js>> {
            let active = looks::active_file();
            let list = Array::new(ctx.clone())?;
            for (i, theme) in looks::list().into_iter().enumerate() {
               let item = Object::new(ctx.clone())?;
               item.set("active", active.as_deref() == Some(theme.file.as_str()))?;
               item.set("id", theme.file)?;
               item.set("name", theme.name)?;
               if let Some(description) = theme.description {
                  item.set("description", description)?;
               }
               let authors = Array::new(ctx.clone())?;
               if let Some(author) = theme.author {
                  authors.set(0, author)?;
               }
               item.set("authors", authors)?;
               list.set(i, item)?;
            }
            Ok(list)
         },
      )?,
   )?;
   let owner = Owner::Js(plugin.to_owned());
   object.set(
      "apply",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| {
         looks::apply_file(owner.clone(), &id).map_err(|err| Exception::throw_message(&ctx, &err))
      })?,
   )?;
   let owner = Owner::Js(plugin.to_owned());
   object.set(
      "setCss",
      Function::new(ctx.clone(), move |css: String| {
         looks::set_css(owner.clone(), &css)
      })?,
   )?;
   object.set("clear", Function::new(ctx.clone(), looks::clear)?)?;
   let owner = Owner::Js(plugin.to_owned());
   object.set(
      "reload",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
         if !looks::owns_file(&owner) {
            return Ok(false);
         }
         looks::reload()
            .map(|()| true)
            .map_err(|err| Exception::throw_message(&ctx, &err))
      })?,
   )?;
   object.set("quickCss", Function::new(ctx.clone(), looks::quick_css)?)?;
   object.set(
      "openThemesDir",
      Function::new(ctx.clone(), |ctx: Ctx<'js>| -> rquickjs::Result<()> {
         Err(Exception::throw_message(
            &ctx,
            "phones have no themes folder to open",
         ))
      })?,
   )?;
   Ok(object)
}
