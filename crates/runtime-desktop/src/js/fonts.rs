//! `phoenix.fonts` on desktop: Discord's fonts swapped through
//! [`crate::gpui_font`].

use rquickjs::{
   Ctx,
   Function,
   Object,
   prelude::Opt,
};

use crate::{
   gpui_font,
   looks::{
      self,
      Owner,
   },
};

pub fn object<'js>(ctx: &Ctx<'js>, plugin: &str) -> rquickjs::Result<Object<'js>> {
   let fonts = Object::new(ctx.clone())?;
   fonts.set(
      "supported",
      Function::new(ctx.clone(), gpui_font::is_supported)?,
   )?;
   fonts.set("list", Function::new(ctx.clone(), gpui_font::families)?)?;
   let owner = plugin.to_owned();
   fonts.set(
      "set",
      Function::new(ctx.clone(), move |choice: Opt<Object<'js>>| {
         let get = |key: &str| {
            choice
               .0
               .as_ref()
               .and_then(|o| o.get::<_, Option<String>>(key).ok().flatten())
               .unwrap_or_default()
         };
         looks::set_fonts(Owner::Js(owner.clone()), &get("main"), &get("mono"));
      })?,
   )?;
   fonts.set(
      "clear",
      Function::new(ctx.clone(), looks::clear_fonts)?,
   )?;
   Ok(fonts)
}
