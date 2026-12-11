//! GPUI's `Svg` builders and Discord's asset loader, both found from a bundled
//! icon every build so far draws with `svg().path(..)`.

use crate::{
   Found,
   index::{
      Index,
      Op,
      flow,
   },
   one,
};

const BUNDLED_SVG: &[u8] = b"features_ui/platform-spotify.svg";

/// GPUI's `Svg` element builders.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SvgBuilders {
   /// `svg()`: `(sret, &caller_location) -> Svg`.
   pub new:       usize,
   /// `Svg::path`: `(sret, svg, &'static str ptr, len) -> Svg`.
   pub path:      usize,
   /// `Svg::into_any_element`: `(sret, svg) -> AnyElement`.
   pub into_any:  usize,
   /// `Svg`'s size, which `into_any` moves.
   pub size:      usize,
   /// Where `Svg` keeps its boxed `StyleRefinement`.
   pub style_box: usize,
}

/// Locates [`SvgBuilders`] in the function drawing `BUNDLED_SVG`.
///
/// `svg()` is the call before the path is loaded, `path` the call after it,
/// and `into_any` the last call writing the function's own return slot. A
/// style setter on the way loads the style box from the `Svg` it takes.
pub fn svg_builders(ix: &Index<'_>) -> Found<SvgBuilders> {
   /// How many calls after `path` a style setter comes.
   const SETTERS: usize = 6;
   const HEAD: usize = 16;
   let isa = ix.isa;
   let (Some(first), Some(second), Some(size_arg)) = (isa.arg(0), isa.arg(1), isa.arg(2)) else {
      return Err("no argument registers".to_owned());
   };
   let mut draws = ix
      .text(BUNDLED_SVG)
      .into_iter()
      .flat_map(|anchor| ix.loads_of(anchor..anchor + 1))
      .filter_map(|(site, _)| Some((ix.function(site)?, site)))
      .collect::<Vec<_>>();
   draws.dedup_by_key(|(func, _)| func.start);
   let (func, load) = one("bundled SVG draw", &draws)?;
   let steps = func.steps();
   let at = steps
      .iter()
      .position(|step| step.at == load)
      .ok_or("SVG path load not decoded")?;
   let callee = |index: usize| {
      match steps[index].op {
         Op::Call(callee) => Some(callee),
         _ => None,
      }
   };
   let new = (0..at)
      .rev()
      .find_map(callee)
      .ok_or("svg() call not found")?;
   let after = (at..steps.len()).filter_map(callee).collect::<Vec<_>>();
   let path = *after.first().ok_or("Svg::path call not found")?;
   let style_box = after
      .iter()
      .skip(1)
      .take(SETTERS)
      .find_map(|&setter| {
         ix.func(setter).ok()?.head(HEAD).iter().find_map(|step| {
            match step.op {
               Op::Load {
                  base,
                  offset,
                  size: 8,
                  ..
               } if (base == first || base == second) && (0x100..0x800).contains(&offset) => {
                  usize::try_from(offset).ok()
               },
               _ => None,
            }
         })
      })
      .ok_or("Svg style box not found")?;
   // ELF arm64 builds call it from an outlined stub, and ELF builds place
   // their unwind landing pads after the `ret`.
   let flat = func.flat_steps();
   let body = flat
      .iter()
      .position(|step| step.op == Op::Ret)
      .map_or(&flat[..], |ret| &flat[..ret]);
   let mut writes_ret = Vec::new();
   flow::follow(isa, body, isa.sret(), |step, holds| {
      if let Op::Call(callee) = step.op
         && holds(isa.sret())
      {
         writes_ret.push(callee);
      }
   });
   let into_any = *writes_ret.last().ok_or("Svg::into_any call not found")?;
   let size = ix
      .func(into_any)?
      .head(HEAD)
      .iter()
      .find_map(|step| {
         match step.op {
            Op::Imm { reg, value } if reg == size_arg => usize::try_from(value).ok(),
            _ => None,
         }
      })
      .filter(|&size| style_box + 8 <= size && size < 0x1000)
      .ok_or("Svg size not found")?;
   Ok(SvgBuilders {
      new,
      path,
      into_any,
      size,
      style_box,
   })
}

/// Discord's asset loader, `(sret, path ptr, path len) -> Option<Vec<u8>>`.
///
/// It ends at the bundle holding `BUNDLED_SVG`. The bundle sorts records
/// `{path ptr, path len, index}`; its descriptor points at their start, and the
/// loader loads the descriptor. ELF images also hold the descriptor's address
/// as relocation addends, which no code loads.
pub fn asset_load(ix: &Index<'_>) -> Found<usize> {
   let image = ix.image;
   let record = |slot: usize| {
      let ptr = image.read_usize(slot)?;
      let len = image.read_usize(slot + 8)?;
      let index = image.read_usize(slot + 16)?;
      let path = image
         .read(ptr, len)
         .filter(|_| (3..=200).contains(&len) && index < 100_000)?;
      path
         .iter()
         .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(byte))
         .then_some(())
   };
   let mut slots = ix
      .text(BUNDLED_SVG)
      .into_iter()
      .flat_map(|string| image.pointers_to(string))
      .filter(|&slot| {
         image.read_usize(slot + 8) == Some(BUNDLED_SVG.len()) && record(slot).is_some()
      })
      .collect::<Vec<_>>();
   slots.dedup();
   let mut start = one("bundled SVG record", &slots)?;
   while let Some(previous) = start.checked_sub(24)
      && record(previous).is_some()
   {
      start = previous;
   }
   let descriptors = image
      .pointers_to(start)
      .into_iter()
      .filter(|&descriptor| !ix.loaders(descriptor..descriptor + 1).is_empty())
      .collect::<Vec<_>>();
   let descriptor = one("asset bundle", &descriptors)?;
   // The bundle's iterator loads the descriptor too, but never branches; the
   // loader searches the sorted records.
   let loaders = ix.loaders(descriptor..descriptor + 1).filter(|func| {
      func
         .steps()
         .iter()
         .any(|step| matches!(step.op, Op::Branch(_)))
   });
   Ok(loaders.one("asset loader")?.start)
}
