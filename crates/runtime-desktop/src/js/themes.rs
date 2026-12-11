//! `phoenix.themes` on desktop: `.theme.css` themes through
//! [`crate::gpui_theme`], with the method names Android's themes use.

use rquickjs::{
   Array,
   Ctx,
   Exception,
   Function,
   Object,
};

use crate::{
   gpui_theme,
   looks::{
      self,
      Owner,
   },
};

pub fn object<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let themes = Object::new(ctx.clone())?;
   themes.set(
      "supported",
      Function::new(ctx.clone(), gpui_theme::is_supported)?,
   )?;
   themes.set(
      "list",
      Function::new(
         ctx.clone(),
         |ctx: Ctx<'js>| -> rquickjs::Result<Array<'js>> {
            let active = looks::active_file();
            let arr = Array::new(ctx.clone())?;
            for (i, theme) in gpui_theme::list(&looks::themes_dir()).into_iter().enumerate() {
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
               arr.set(i, item)?;
            }
            Ok(arr)
         },
      )?,
   )?;
   let owner = plugin.to_owned();
   themes.set(
      "apply",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: String| {
         looks::apply_file(Owner::Js(owner.clone()), &id)
            .map_err(|err| Exception::throw_message(&ctx, &err))
      })?,
   )?;
   let owner = plugin.to_owned();
   themes.set(
      "setCss",
      Function::new(ctx.clone(), move |css: String| {
         looks::set_css(Owner::Js(owner.clone()), &css)
      })?,
   )?;
   themes.set(
      "clear",
      Function::new(ctx.clone(), looks::clear_theme)?,
   )?;
   attach_reload(ctx, &themes, plugin)?;
   themes.set(
      "quickCss",
      Function::new(ctx.clone(), crate::mana_theme::quick_css)?,
   )?;
   themes.set(
      "openThemesDir",
      Function::new(ctx.clone(), || {
         let dir = looks::themes_dir();
         std::thread::spawn(move || gpui_theme::open_dir(&dir));
      })?,
   )?;
   Ok(themes)
}

fn attach_reload<'js>(
   ctx: &Ctx<'js>,
   themes: &Object<'js>,
   plugin: &str,
) -> rquickjs::Result<()> {
   let owner = plugin.to_owned();
   themes.set(
      "reload",
      Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
         if !crate::mana_theme::is_supported() {
            return Ok(false);
         }
         if !looks::owns_file(&Owner::Js(owner.clone())) {
            return Ok(false);
         }
         crate::mana_theme::reload_active()
            .map(|reloaded| reloaded.unwrap_or(false))
            .map_err(|err| Exception::throw_message(&ctx, &err))
      })?,
   )?;
   Ok(())
}
