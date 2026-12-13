//! The GIF picker and its search bar, where plugins add buttons.

use std::collections::BTreeSet;

use iced_x86::Mnemonic;
use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      LITERAL_REACH,
      Native,
      Op,
      Reg,
      flow::{
         self,
         Val,
      },
      op,
   },
   locate::regs_of,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GifPicker {
   /// `fn(out: &mut AnyElement, picker, window, cx) -> out`, the whole picker.
   pub render:     usize,
   /// `fn(out: &mut Div, div, ..) -> out`, returning the finished row around
   /// the search input.
   pub search_bar: usize,
   /// The render's `Div::child(out, header, row)` adding the row that holds
   /// the search input (and the back arrow in a category or search), where
   /// buttons go after the input. Found on builds that add the bar's children
   /// in the render.
   pub header_row: Option<usize>,
}

/// Calls the render makes to `Div::child`-like functions shared by at least
/// this many sites, where the bar's own steps have two.
const SHARED: usize = 1000;

/// The render's `Div::child` adding the row around the search input. Windows
/// 2.0.3 builds each picker mode's header in its own match arm ahead of the
/// bar, and the GIF tab's is the first `Div::child` handed the input or what
/// a call or a copy made from it (the bar's reused out slot leads to a row
/// that never draws). On older builds the input reaches no `Div::child`
/// before the bar, and the second one after the bar adds the row. macOS arm64
/// 2.0.100825 adds the input to the bar's own output after the bar and hands
/// that row to the header's first `Div::child` after it, so on arm64 a row
/// joining the bar's output with the input counts after the bar too. x86 2498
/// joins one as well, which Discord draws under the input.
fn header_row(ix: &Index<'_>, render: &Func<'_>, bar: usize) -> Found<usize> {
   const RSI: Reg = 6;
   const RDI: Reg = 7;
   let calls = render.calls_at();
   let after = calls
      .iter()
      .rposition(|&(_, callee)| callee == bar)
      .ok_or("GIF search bar is not called from the render")?;
   let bar_site = calls[after].0;
   let steps = render.flat_steps();
   let regs = regs_of(ix, &steps);
   let (Some(slot), Some(arg)) = (ix.isa.slot(), ix.isa.slot_arg(1)) else {
      return Err("no child argument register".to_owned());
   };
   let stack = |at: usize, reg: Reg| {
      match regs[at][usize::from(reg)] {
         Val::Stack(offset) => Some(offset),
         _ => None,
      }
   };
   let call_at = |site: usize| {
      steps
         .iter()
         .position(|step| step.at == site && flow::calls(step))
   };
   let child = calls[after + 1..]
      .iter()
      .filter(|&&(site, callee)| {
         call_at(site).is_some_and(|at| stack(at, arg).is_some()) && !imported(ix, callee)
      })
      .map(|&(_, callee)| callee)
      .find(|&callee| ix.call_sites(callee).len() >= SHARED)
      .ok_or("no Div::child after the GIF search bar")?;
   let bar_at = call_at(bar_site).ok_or("GIF search bar call does not decode")?;
   let input_row = || {
      let load = input_load(ix, render)?;
      // Outlined stubs keep their own addresses in the flat steps.
      let load = steps.iter().position(|step| step.at == load)?;
      let input = load + steps[load..].iter().position(flow::calls)?;
      let mut rows = Rows {
         made:    BTreeSet::from([stack(input, slot)?]),
         joined:  BTreeSet::new(),
         bar_out: None,
      };
      for (at, step) in steps.iter().enumerate().skip(input + 1) {
         let copy = match step.op {
            _ if matches!(step.native, Native::X86(Mnemonic::Movsb)) => Some((RDI, RSI)),
            Op::Call(target) if ix.is_block_copy(target) || copies(ix, target, &regs[at]) => {
               ix.isa.arg(0).zip(ix.isa.arg(1))
            },
            _ => None,
         };
         if let Some((to, from)) = copy {
            if let Some(dest) = stack(at, to) {
               rows.copy(dest, stack(at, from));
            }
            continue;
         }
         if !flow::calls(step) {
            continue;
         }
         if step.op == Op::Call(child)
            && let Some(src) = stack(at, arg)
            && rows.made.contains(&src)
         {
            return (at < bar_at || (ix.isa == Isa::Aarch64 && rows.joined.contains(&src)))
               .then_some(step.at)
               .filter(|&site| (render.start..render.end).contains(&site));
         }
         let Some(out) = stack(at, slot) else {
            continue;
         };
         let args = (0..3)
            .filter_map(|index| ix.isa.slot_arg(index))
            .filter_map(|reg| stack(at, reg))
            .filter(|&src| src != out)
            .collect::<Vec<isize>>();
         rows.call(out, &args, at == bar_at);
      }
      None
   };
   if let Some(site) = input_row() {
      return Ok(site);
   }
   calls[after + 1..]
      .iter()
      .filter(|&&(_, callee)| callee == child)
      .nth(1)
      .map(|&(site, _)| site)
      .ok_or_else(|| "no GIF header row after the search bar".to_owned())
}

/// The render's first load of the search input's id.
fn input_load(ix: &Index<'_>, render: &Func<'_>) -> Option<usize> {
   ix.text(b"gif-search")
      .into_iter()
      .flat_map(|hit| {
         let loads = ix.loads_of(hit.saturating_sub(LITERAL_REACH)..hit + 1);
         let closest = loads.iter().map(|&(_, target)| target).max();
         loads
            .into_iter()
            .filter(move |&(_, target)| Some(target) == closest)
      })
      .map(|(site, _)| site)
      .filter(|&site| {
         ix.function(site)
            .is_some_and(|func| func.start == render.start)
      })
      .min()
}

/// The frame slots holding what was made from the search input.
struct Rows {
   made:    BTreeSet<isize>,
   /// Those also built from the bar's output.
   joined:  BTreeSet<isize>,
   /// The bar's output, until something else is written there.
   bar_out: Option<isize>,
}

impl Rows {
   fn copy(&mut self, dest: isize, src: Option<isize>) {
      let from = |set: &BTreeSet<isize>| src.is_some_and(|src| set.contains(&src));
      let (made, joined) = (from(&self.made), from(&self.joined));
      Self::mark(&mut self.made, dest, made);
      Self::mark(&mut self.joined, dest, joined);
      self.bar_out = self.bar_out.filter(|&bar| bar != dest);
   }

   /// A call writing `out` from `args`, the bar's own when `bar`.
   fn call(&mut self, out: isize, args: &[isize], bar: bool) {
      let handed = args.iter().any(|src| self.made.contains(src));
      let joins = handed
         && (args.iter().any(|src| self.joined.contains(src))
            || self.bar_out.is_some_and(|bar| args.contains(&bar)));
      Self::mark(&mut self.made, out, handed);
      Self::mark(&mut self.joined, out, joins);
      self.bar_out = if bar {
         Some(out)
      } else {
         self.bar_out.filter(|&bar| bar != out)
      };
   }

   fn mark(set: &mut BTreeSet<isize>, slot: isize, on: bool) {
      if on {
         set.insert(slot);
      } else {
         set.remove(&slot);
      }
   }
}

/// Whether `target` is an arm64 import thunk (`adrp x16; ldr x16; br x16`),
/// reached through at most two lone `b` islands, as Mach-O and ELF builds
/// call `memcpy`.
fn imported(ix: &Index<'_>, mut target: usize) -> bool {
   const HEAD: usize = 3;
   if ix.isa != Isa::Aarch64 {
      return false;
   }
   for _ in 0..3 {
      let head = op::decode_head(ix.image, ix.isa, target, target + HEAD * 4, HEAD);
      match head.first().map(|step| step.op) {
         Some(Op::Jump(next)) if next != target => target = next,
         _ => {
            return head
               .iter()
               .any(|step| matches!(step.native, Native::Arm64(Insn::Br { .. })));
         },
      }
   }
   false
}

/// An imported call copying a constant length between two frame slots, as
/// `memcpy` does.
fn copies(ix: &Index<'_>, target: usize, regs: &flow::Regs) -> bool {
   let held = |index: usize| ix.isa.arg(index).map(|reg| regs[usize::from(reg)]);
   imported(ix, target)
      && matches!(held(0), Some(Val::Stack(_)))
      && matches!(held(1), Some(Val::Stack(_)))
      && matches!(held(2), Some(Val::Imm(_)))
}

/// The picker's render loads the search input's id, `gif-search`, and builds
/// the bar from functions favorites mode's header calls too: callees of the
/// render with exactly one other caller, itself called from the render or a
/// callee of it. Older builds return the finished bar from one builder. 2498
/// only styles the bar there and adds the input and icon after it through two
/// `Div::child` copies (two or three calls each, where the builder makes
/// more), so the last of those in the render returns the finished bar. Only
/// calls before the first exit count, since arm64 copies tail-jump to `memcpy`
/// and macOS puts unwind cleanup after that jump.
fn search_bar(ix: &Index<'_>, render: &Func<'_>) -> Found<(usize, bool)> {
   let calls = render.calls();
   let found = calls
      .iter()
      .copied()
      .filter(|&callee| {
         let sites = ix.call_sites(callee);
         if sites.len() != 2 {
            return false;
         }
         let others = sites
            .iter()
            .filter_map(|&site| ix.function(site))
            .filter(|func| func.start != render.start)
            .collect::<Vec<_>>();
         let [other] = others.as_slice() else {
            return false;
         };
         other.callers().iter().any(|caller| {
            caller.start == render.start
               || caller
                  .callers()
                  .iter()
                  .any(|grand| grand.start == render.start)
               || calls.contains(&caller.start)
         })
      })
      .collect::<std::collections::BTreeSet<_>>();
   // macOS also shares the ids of the bar's items, which call nothing.
   let (children, builders): (Vec<_>, Vec<_>) = found
      .into_iter()
      .filter_map(|callee| Some((callee, hot_calls(&ix.function(callee)?))))
      .filter(|&(_, hot)| hot > 0)
      .partition(|&(_, hot)| hot <= 3);
   let children = children
      .into_iter()
      .map(|(callee, _)| callee)
      .collect::<Vec<_>>();
   let builders = builders
      .into_iter()
      .map(|(callee, _)| callee)
      .collect::<Vec<_>>();
   let in_render = |callee: usize| {
      ix.call_sites(callee)
         .iter()
         .copied()
         .filter(|&site| ix.function(site).is_some_and(|func| func.start == render.start))
         .max()
   };
   // Later builds also share the empty results view with favorites mode, and
   // build it after the bar's steps.
   let first_child = children.iter().filter_map(|&child| in_render(child)).min();
   let before = builders
      .iter()
      .copied()
      .filter(|&builder| first_child.is_none_or(|child| in_render(builder) < Some(child)))
      .collect::<Vec<usize>>();
   let builder = crate::one(
      "GIF search bar",
      if before.is_empty() {
         &builders
      } else {
         &before
      },
   )?;
   let built = in_render(builder).ok_or("GIF search bar is not called from the render")?;
   Ok(children
      .into_iter()
      .filter_map(|child| Some((in_render(child)?, child)))
      .filter(|&(site, _)| site > built)
      .max()
      .map_or((builder, false), |(_, child)| (child, true)))
}

/// The calls `func` makes before its first return or tail jump, with arm64
/// outlined stubs in place. Linux builds place the landing pads, which drop
/// locals and resume unwinding, after it, and macOS ends in a jump to an
/// outlined epilogue.
fn hot_calls(func: &Func<'_>) -> usize {
   let steps = func.flat_steps();
   let end = steps
      .iter()
      .position(|step| {
         match step.op {
            Op::Ret => true,
            Op::Jump(target) => !(func.start..func.end).contains(&target),
            _ => false,
         }
      })
      .unwrap_or(steps.len());
   steps[..end]
      .iter()
      .filter(|step| matches!(step.op, Op::Call(_)))
      .count()
}

pub fn gif_picker(ix: &Index<'_>) -> Found<GifPicker> {
   // Later builds load `gif-search` in a second function and prefix the
   // literals of the back, play, hover and preview ids with it.
   let render = ix
      .literal(b"gif-search")
      .filter(|func| search_bar(ix, func).is_ok())
      .one("GIF picker render")
      .or_else(|_| ix.literal(b"gif-search").one("GIF picker render"))?;
   let (search_bar, steps) = search_bar(ix, &render)?;
   let header_row = if steps {
      Some(header_row(ix, &render, search_bar)?)
   } else {
      None
   };
   Ok(GifPicker {
      render: render.start,
      search_bar,
      header_row,
   })
}

/// `<ChatPaneView as PanePickers>::chat_send_gif_link`, which sends the link
/// of the GIF the picker chose.
///
/// Its async block's span is entered by one function, called only by the
/// entity update that runs it, called only by the send itself. On Windows
/// arm64 100825 two unrelated loads resolve to the middle of the span's name,
/// so the name is matched from its start.
pub fn gif_send(ix: &Index<'_>) -> Found<usize> {
   let span = ix
      .literal(
         b"<discord_desktop_chat::chat::pane::ChatPaneView as \
           discord_desktop_chat::chat::pane_pickers::PanePickers>::chat_send_gif_link::{{closure}}",
      )
      .one("GIF send span")
      .or_else(|_| {
         ix.literal(b"::chat_send_gif_link::{{closure}}")
            .one("GIF send span")
      })?;
   let update = span.callers().one("GIF send update")?;
   update.callers().one("GIF send").map(|func| func.start)
}
