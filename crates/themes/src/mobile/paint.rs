//! Paints a theme into the four mobile color tables.

use std::collections::{
   BTreeMap,
   BTreeSet,
};

use super::{
   Base,
   Rgba,
   SlotMap,
   from_rgba,
   to_rgba,
};
use crate::{
   color::Color,
   spec::{
      LOWEST_BACKGROUND,
      ThemeSpec,
   },
};

/// What a theme reached on one base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
   /// Slots the theme wrote.
   pub written:   usize,
   /// Names the theme sets that reach no mobile slot, snake case and sorted.
   pub unmatched: Vec<String>,
}

/// The four tables to hand Phoenix, in [`Base`] order, and what reached them.
#[derive(Clone, Debug, PartialEq)]
pub struct Painted {
   pub tables:   [Vec<Rgba>; 4],
   pub coverage: [Coverage; 4],
}

/// One table being painted, with the slots written so far.
struct Canvas<'a> {
   table:     &'a mut [Rgba],
   written:   Vec<bool>,
   unmatched: BTreeSet<String>,
}

impl Canvas<'_> {
   fn put(&mut self, at: usize, color: Color) {
      if let Some(slot) = self.table.get_mut(at) {
         *slot = to_rgba(color);
         self.written[at] = true;
      }
   }
}

/// The colors a stylesheet or manifest gives on `base`, keyed by snake case
/// name.
fn spec_colors(spec: &ThemeSpec, base: Base, backdrop: Color) -> BTreeMap<String, Color> {
   let palette = spec.resolve(base.mode());
   // No shader draws on mobile, so translucent surfaces meant to show one
   // would show stale content instead.
   let palette = if spec.has_shader {
      palette.opaque(backdrop)
   } else {
      palette
   };
   palette
      .tokens
      .into_iter()
      .map(|(name, color)| (name.replace('-', "_"), color))
      .collect()
}

impl SlotMap {
   /// Paints `layers` over this build's stock tables, each layer over the one
   /// before (a theme, then quick CSS). No layers gives the stock tables, and
   /// painting the same layers twice gives the same tables.
   #[must_use]
   pub fn paint(&self, layers: &[ThemeSpec]) -> Painted {
      let mut tables = self.stock.clone();
      let coverage = Base::ALL.map(|base| {
         let backdrop = from_rgba(
            self
               .slot_of(&LOWEST_BACKGROUND.replace('-', "_"))
               .map_or([0.0, 0.0, 0.0, 1.0], |at| self.stock[base.index()][at]),
         );
         let table = &mut tables[base.index()];
         let mut canvas = Canvas {
            written: vec![false; table.len()],
            table,
            unmatched: BTreeSet::new(),
         };
         for spec in layers {
            self.paint_names(&spec_colors(spec, base, backdrop), &mut canvas);
         }
         Coverage {
            written:   canvas.written.iter().filter(|&&w| w).count(),
            unmatched: canvas.unmatched.into_iter().collect(),
         }
      });
      Painted { tables, coverage }
   }

   /// Writes every slot whose own name, tie, or alias `colors` sets, and
   /// notes the names that reach none.
   fn paint_names(&self, colors: &BTreeMap<String, Color>, canvas: &mut Canvas<'_>) {
      for (at, sources) in &self.plan {
         if let Some(&color) = sources.iter().find_map(|name| colors.get(*name)) {
            canvas.put(*at, color);
         }
      }
      canvas.unmatched.extend(
         colors
            .keys()
            .filter(|name| !self.reaches.contains(name.as_str()))
            .cloned(),
      );
   }
}
