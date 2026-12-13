//! GPUI's `Svg` builders and Discord's asset loader, both found from a bundled
//! icon every build so far draws with `svg().path(..)`.

use crate::{
   Found,
   index::{
      Func,
      Index,
      Op,
      Step,
      Value,
      op,
      flow::{
         self,
         Val,
      },
   },
   locate::{
      kept,
      passes_on,
      regs_of,
      selectable::holders,
   },
   locate::abi::{
      Abi,
      Arg::{
         Ptr,
         Scalar,
      },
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
   // macOS arm64 sets up a call's return slot and arguments in outlined stubs,
   // so a stub can be the first call after the path load.
   let steps = func.flat_steps();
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
   if [new, path]
      .into_iter()
      .any(|builder| ix.outlined(builder, 12).is_some())
   {
      return Err(format!("Svg builders resolved to an outlined stub: {new:#x}, {path:#x}"));
   }
   let style_box = after
      .iter()
      .skip(1)
      .take(SETTERS)
      .find_map(|&setter| {
         ix.func(setter).ok()?.flat_steps().iter().take(HEAD).find_map(|step| {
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
   Abi::sret(&[Ptr]).check(ix, "Svg::new", new)?;
   Abi::sret(&[Ptr, Ptr, Scalar]).check(ix, "Svg::path", path)?;
   Abi::sret(&[Ptr]).check(ix, "Svg::into_any", into_any)?;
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

/// What [`svg_layout`] finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SvgLayout {
   /// `Svg`'s layout: `(window, global_id, app, svg)`, run with the `Svg`'s
   /// own ID on the window's stack and before its style is read.
   pub layout:    usize,
   /// [`SvgBuilders::style_box`].
   pub style_box: usize,
}

/// Locates [`SvgLayout`].
///
/// `Svg`'s `request_layout` clears the phase byte after the `Svg`
/// (`SvgBuilders::size` in) and sets it to `RequestLayout`, 1, where
/// `prepaint` sets 3. It calls, through a thunk that reorders the arguments,
/// this `window.rs` function, which keeps the window and the `Svg`. Another
/// element of the same size calls it too. The thunk is an outlined stub on
/// arm64, which [`Func::calls`] sees through, and a function of its own on
/// x86-64.
pub fn svg_layout(ix: &Index<'_>, svg: &SvgBuilders) -> Found<SvgLayout> {
   const HEAD: usize = 24;
   /// Bytes a thunk's moves and jump take.
   const THUNK: usize = 32;
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let size = isize::try_from(svg.size).map_err(|err| err.to_string())?;
   let requests = ix
      .heads(HEAD, |head| {
         head.iter().any(|step| {
            matches!(step.op, Op::Store { base, offset, size: 1, .. } if base == this && offset == size)
         })
      })
      .filter(|func| {
         let steps = func.steps();
         let held = holders(ix.isa, &steps, this);
         let regs = regs_of(ix, &steps);
         steps.iter().zip(held).zip(regs).any(|((step, set), regs)| {
            let Op::Store { value, base, offset, .. } = step.op else {
               return false;
            };
            let value = match value {
               Value::Imm(value) => Val::Imm(value),
               Value::Reg(reg) => regs[usize::from(reg)],
            };
            offset == size && set & 1 << base != 0 && value == Val::Imm(1)
         })
      });
   // A Windows thunk is a leaf with no unwind entry and padding after its
   // jump, so it is read from the call to its jump.
   let through = |call: usize| {
      let mut steps = op::decode(ix.image, ix.isa, call, call + THUNK);
      steps.truncate(steps.iter().position(|step| matches!(step.op, Op::Jump(_))).map_or(0, |at| at + 1));
      match steps.split_last() {
         Some((
            Step {
               op: Op::Jump(tail), ..
            },
            moves,
         )) if moves.iter().all(|step| {
            matches!(step.op, Op::Move { .. })
               || matches!(step.op, Op::Load { base, .. } if base == ix.isa.sp())
         }) =>
         {
            *tail
         },
         _ => call,
      }
   };
   let window = ix.source("src/window.rs");

   let mut found = requests
      .iter()
      .flat_map(Func::calls)
      .map(through)
      .filter(|&call| {
         window
            .iter()
            .any(|func| func.start == call && kept(ix, func, 3, HEAD))
      })
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   let layout = one("Svg's layout", &found)?;
   passes_on(ix, &ix.func(layout)?)?;
   Ok(SvgLayout {
      layout,
      style_box: svg.style_box,
   })
}
