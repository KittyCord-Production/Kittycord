//! Message headers, where `phoenix.ui.addMessageHeaderDecoration` draws.
//!
//! Headers are Discord's own node trees. Each display mode's row builder loads
//! the `header-app-tag-` element id template and adds the author's name with
//! one `child_node(node, child)` call, itself or in a helper only it calls,
//! passing what a producer only the builders call returned. Decorations are
//! drawn as Discord's node SVG leaves.

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Regs,
         Val,
      },
   },
   locate::{
      clears,
      regs_of,
      rows,
   },
   one,
   only,
};

/// The app tag's element id template, loaded by every header row builder.
const HEADER_APP_TAG: &[u8] = b"\x0fheader-app-tag-\xc0\x00";
/// The most header row builders a build has had.
pub const MAX_HEADER_BUILDERS: usize = 3;
/// A bundled icon drawn as a node SVG leaf.
const NODE_SVG: &[u8] = b"features_ui/partner.svg";
/// How many steps before the template its id argument is stored.
const ID_REACH: usize = 8;
/// How many steps after `svg_new` the leaf is pushed.
const PUSH_REACH: usize = 24;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MessageHeader {
   /// The calls adding the name, one per display mode.
   pub sites:      Vec<HeaderSite>,
   /// `child_node(node, child) -> node`, adding a node as a child.
   pub child_node: usize,
   pub svg:        NodeSvg,
}

impl MessageHeader {
   /// The name producer the most display modes share.
   #[must_use]
   pub fn shared_producer(&self) -> Option<usize> {
      let users = |producer: usize| {
         self
            .sites
            .iter()
            .filter(|site| site.producer == Some(producer))
            .count()
      };
      self
         .sites
         .iter()
         .filter_map(|site| site.producer)
         .max_by_key(|&producer| users(producer))
   }
}

/// A `child_node` call adding the name wrapper to a header row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeaderSite {
   pub site:     usize,
   /// The row builder making the call, itself or through a helper.
   pub builder:  usize,
   /// The function whose result is the name wrapper, when the builders don't
   /// inline it.
   pub producer: Option<usize>,
   /// The message id sits at this offset from the frame at the call: `rbp` on
   /// Win64, the stack pointer elsewhere.
   pub slot:     usize,
}

/// Discord's node SVG leaf, drawn from an asset path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NodeSvg {
   /// `svg_new(out, path ptr, path len, size: f32)`.
   pub new:   usize,
   /// `push_svg(node, &leaf) -> node`, moving the leaf into a boxed child.
   pub push:  usize,
   /// The leaf's color tag (`1` when set); the packed color follows it.
   pub color: usize,
   /// The leaf's size, which `push_svg` copies.
   pub size:  usize,
}

/// The register frame slots are addressed from.
const fn frame_reg(isa: Isa) -> Reg {
   match isa {
      Isa::X86_64 { win64: true } => 5,
      _ => isa.sp(),
   }
}

/// Locates [`MessageHeader`].
pub fn message_header(ix: &Index<'_>) -> Found<MessageHeader> {
   let anchor = one("header-app-tag template", &ix.text(HEADER_APP_TAG))?;
   let builders = ix.flat_loaders(anchor..anchor + 1);
   if !(2..=MAX_HEADER_BUILDERS).contains(&builders.len()) {
      return Err(format!(
         "the app tag template is loaded by {} functions",
         builders.len()
      ));
   }
   let starts = builders.iter().map(|func| func.start).collect::<Vec<_>>();
   let flat = builders
      .iter()
      .map(|func| (func.start, func.flat_steps()))
      .collect::<Vec<_>>();

   let child_nodes = flat
      .iter()
      .flat_map(|(_, steps)| steps)
      .filter_map(|step| {
         match step.op {
            Op::Call(callee) => Some(callee),
            _ => None,
         }
      })
      .filter(|&callee| is_child_node(ix, callee))
      .collect::<Vec<_>>();
   let child_node = only(child_nodes, "header child_node")?;

   let sites = flat
      .iter()
      .map(|(builder, steps)| name_site(ix, *builder, steps, &starts, child_node, anchor))
      .collect::<Found<Vec<_>>>()?;
   Ok(MessageHeader {
      sites,
      child_node,
      svg: node_svg(ix, child_node)?,
   })
}

/// Whether `func` wraps its second argument as a node child: a zero tag and
/// the handle 8 bytes after it, both on the stack.
fn is_child_node(ix: &Index<'_>, func: usize) -> bool {
   const HEAD: usize = 16;
   let Some(child) = ix.isa.arg(1) else {
      return false;
   };
   let Ok(func) = ix.func(func) else {
      return false;
   };
   let steps = func.leaf_steps().into_iter().take(HEAD).collect::<Vec<_>>();
   let regs = regs_of(ix, &steps);
   let stack = |at: usize, base: Reg| {
      match regs[at][usize::from(base)] {
         Val::Stack(sp) => Some(sp),
         _ => None,
      }
   };
   let mut tags = Vec::new();
   let mut handles = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let (value, base, offset, size) = if let Op::Store {
         value,
         base,
         offset,
         size,
      } = step.op
      {
         (value, base, offset, size)
      } else {
         let Some((base, offset, size)) = clears(ix, step) else {
            continue;
         };
         (Value::Imm(0), base, offset, size)
      };
      let Some(sp) = stack(at, base) else {
         continue;
      };
      if size == 4 && ix.isa.is_zero(value) {
         tags.push(sp + offset);
      } else if size == 8 && value == Value::Reg(child) {
         handles.push(sp + offset);
      }
   }
   tags.iter().any(|tag| handles.contains(&(tag + 8)))
}

/// The nearest call before `steps[at]` whose result `reg` holds there, as
/// `(index, callee)`.
pub(crate) fn feeder(isa: Isa, steps: &[Step], at: usize, reg: Reg) -> Option<(usize, usize)> {
   (0..at)
      .rev()
      .filter(|&from| flow::calls(&steps[from]))
      .find_map(|from| {
         let Op::Call(callee) = steps[from].op else {
            return None;
         };
         carries(isa, &steps[from + 1..], at - from - 1, isa.ret(), reg).then_some((from, callee))
      })
}

/// Whether `reg` holds at `steps[at]` what `entry` held on entry.
fn carries(isa: Isa, steps: &[Step], at: usize, entry: Reg, reg: Reg) -> bool {
   let mut kept = false;
   flow::follow(isa, &steps[..=at], entry, |step, holds| {
      if step.at == steps[at].at {
         kept = holds(reg);
      }
   });
   kept
}

/// Where the frame register points before a step, from the function's entry
/// stack pointer.
fn frame_at(isa: Isa, regs: &Regs) -> Option<isize> {
   match regs[usize::from(frame_reg(isa))] {
      Val::Stack(frame) => Some(frame),
      _ => None,
   }
}

/// A name call `name_site` collects: `(call, producer, callers, frame)`, the
/// frame from the builder's entry.
type NameCall = (Step, Option<usize>, usize, Option<isize>);

/// How many builders call `producer`, when only builders do.
fn only_builders(ix: &Index<'_>, builders: &[usize], producer: usize) -> Option<usize> {
   let callers = ix.func(producer).ok()?.flat_callers();
   let only = !callers.is_empty()
      && callers
         .iter()
         .all(|caller| builders.contains(&caller.start));
   only.then_some(callers.len())
}

/// `(producer, callers)` for the producer only builders call whose result
/// `reg` holds at `steps[at]`, through the node methods chained on it since.
fn name_source(
   ix: &Index<'_>,
   steps: &[Step],
   builders: &[usize],
   at: usize,
   reg: Reg,
) -> Option<(usize, usize)> {
   /// Build 101557 sets the name's style between the producer and the add.
   const CHAIN: usize = 3;
   let node = ix.isa.arg(0)?;
   let (mut from, mut producer) = feeder(ix.isa, steps, at, reg)?;
   for _ in 0..CHAIN {
      if let Some(callers) = only_builders(ix, builders, producer) {
         return Some((producer, callers));
      }
      (from, producer) = feeder(ix.isa, steps, from, node)?;
   }
   None
}

/// The one call, in `steps` (`builder`'s) or a helper only `builder` calls,
/// adding what a producer called only by `builders` returned with
/// `child_node`.
fn name_site(
   ix: &Index<'_>,
   builder: usize,
   steps: &[Step],
   builders: &[usize],
   child_node: usize,
   anchor: usize,
) -> Found<HeaderSite> {
   let isa = ix.isa;
   let child = isa.arg(1).ok_or("no argument registers")?;
   let regs = regs_of(ix, steps);
   let mut names = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      if step.op != Op::Call(child_node) {
         continue;
      }
      if let Some((producer, callers)) = name_source(ix, steps, builders, at, child) {
         names.push((*step, Some(producer), callers, frame_at(isa, &regs[at])));
      }
   }
   // From build 2383 each builder hands the name to a helper only it calls,
   // which styles it and then adds it. On 101557 a builder also adds a
   // producer's result only it calls, so the name is the result the most
   // builders share.
   names.extend(helper_names(ix, builder, steps, &regs, builders, child_node));
   // The display modes share the name's producer, Win64's third builder aside.
   let most = names
      .iter()
      .map(|&(_, _, callers, _)| callers)
      .max()
      .unwrap_or(0);
   names.retain(|&(_, _, callers, _)| callers == most);
   let (call, producer, _, frame) = one("header name add", &names)?;
   if matches!(isa, Isa::X86_64 { .. }) && !rows::hookable(ix, &call) {
      return Err(format!(
         "the header name call at {:#x} cannot be hooked",
         call.at
      ));
   }
   let frame = frame.ok_or("the frame is unknown at the header name call")?;
   let id = id_at(steps, &regs, anchor)?;
   Ok(HeaderSite {
      site: call.at,
      builder,
      producer,
      slot: usize::try_from(id - frame)
         .map_err(|_| format!("header message id below the frame ({id:#x})"))?,
   })
}

/// The calls adding the name in the helpers only `builder` calls: the builder
/// hands a helper the name in an argument after the first, and the helper adds
/// it with `child_node` directly or after one call taking it first.
fn helper_names(
   ix: &Index<'_>,
   builder: usize,
   steps: &[Step],
   regs: &[Regs],
   builders: &[usize],
   child_node: usize,
) -> Vec<NameCall> {
   let isa = ix.isa;
   let (Some(node), Some(child)) = (isa.arg(0), isa.arg(1)) else {
      return Vec::new();
   };
   // An x86-64 call pushes the return address below the caller's stack.
   let pushed = if matches!(isa, Isa::X86_64 { .. }) {
      8
   } else {
      0
   };
   let mut names = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let Op::Call(helper) = step.op else {
         continue;
      };
      let Ok(helper) = ix.func(helper) else {
         continue;
      };
      let callers = helper.flat_callers();
      if callers.is_empty() || callers.iter().any(|caller| caller.start != builder) {
         continue;
      }
      // `(argument, producer, callers)` for each name the builder hands it.
      let handed = (1..4)
         .filter_map(|index| {
            let arg = isa.arg(index)?;
            let (producer, users) = name_source(ix, steps, builders, at, arg)?;
            Some((arg, producer, users))
         })
         .collect::<Vec<_>>();
      if handed.is_empty() {
         continue;
      }
      let inner = helper.flat_steps();
      let inner_regs = regs_of(ix, &inner);
      let sp = match regs[at][usize::from(isa.sp())] {
         Val::Stack(sp) => Some(sp - pushed),
         _ => None,
      };
      for (site, call) in inner.iter().enumerate() {
         if call.op != Op::Call(child_node) {
            continue;
         }
         let fed = feeder(isa, &inner, site, child);
         let adds = |arg: Reg| {
            carries(isa, &inner, site, arg, child)
               || fed.is_some_and(|(from, _)| carries(isa, &inner, from, arg, node))
         };
         let frame = sp
            .zip(frame_at(isa, &inner_regs[site]))
            .map(|(sp, at)| sp + at);
         for &(_, producer, users) in handed.iter().filter(|&&(arg, ..)| adds(arg)) {
            names.push((*call, Some(producer), users, frame));
         }
      }
   }
   names
}

/// Where the message id sits from the builder's entry stack pointer: the
/// format argument stored just before the app tag template is loaded holds its
/// address.
fn id_at(steps: &[Step], regs: &[Regs], anchor: usize) -> Found<isize> {
   let template = steps
      .iter()
      .position(|step| matches!(step.op, Op::Addr { target, .. } if target == anchor))
      .ok_or("header app tag load not decoded")?;
   (template.saturating_sub(ID_REACH)..template)
      .rev()
      .find_map(|at| {
         let (reg, ..) = steps[at].op.stored_reg()?;
         match regs[at][usize::from(reg)] {
            Val::Stack(id) => Some(id),
            _ => None,
         }
      })
      .ok_or_else(|| "header message id slot not found".to_owned())
}

/// Locates [`NodeSvg`]: `svg_new` is called right after the bundled icon's path
/// is loaded, and its callers push the leaf, with its color tag set, through
/// `push_svg`, which adds the boxed leaf as `child_node` adds its child.
fn node_svg(ix: &Index<'_>, child_node: usize) -> Found<NodeSvg> {
   /// How many steps after the path load `svg_new` is called.
   const CALL_REACH: usize = 12;
   let news = ix
      .text(NODE_SVG)
      .into_iter()
      .flat_map(|path| ix.loads_of(path..path + 1))
      .filter_map(|(site, _)| {
         let steps = ix.function(site)?.flat_steps();
         let at = steps.iter().position(|step| step.at == site)?;
         steps[at + 1..steps.len().min(at + CALL_REACH)]
            .iter()
            .find_map(|step| {
               match step.op {
                  Op::Call(callee) => Some(callee),
                  _ => None,
               }
            })
      })
      .filter(|&callee| !svg_zeroes(ix, callee).is_empty())
      .collect::<Vec<_>>();
   let new = only(news, "node svg_new")?;

   let mut pushes = ix
      .call_sites(new)
      .into_iter()
      .filter_map(|site| leaf_push(ix, &ix.function(site)?.leaf_steps(), site, new))
      .collect::<Vec<_>>();
   pushes.sort_unstable();
   pushes.dedup();
   // Other elements take a leaf too; `push_svg` is the one the node trees
   // `child_node` builds call most.
   let trees = ix.func(child_node)?.flat_callers();
   let score = |outlined: bool| {
      pushes
         .iter()
         .filter_map(|&(push, color)| {
            let size = leaf_size(ix, push, color, outlined).ok()?;
            let shared = ix.func(push).ok()?.flat_callers().and(&trees).len();
            Some((push, color, size, shared))
         })
         .collect::<Vec<_>>()
   };
   let mut scored = score(false);
   // Newer arm64 builds outline the trees' push into a chain of calls, one of
   // which boxes the leaf.
   if scored.iter().all(|&(.., shared)| shared == 0) {
      scored = score(true);
   }
   let most = scored.iter().map(|&(.., shared)| shared).max().unwrap_or(0);
   let common = scored
      .into_iter()
      .filter(|&(.., shared)| shared == most && shared > 0)
      .map(|(push, color, size, _)| (push, color, size))
      .collect::<Vec<_>>();
   let (push, color, size) = one("node SVG leaf push", &common)?;
   if !svg_zeroes(ix, new).contains(&color) || !(4..size.saturating_sub(4)).contains(&color) {
      return Err(format!("node SVG color at {color:#x}"));
   }
   Ok(NodeSvg {
      new,
      push,
      color,
      size,
   })
}

/// The 4-byte fields `func` zeroes in the leaf it returns, if it builds a leaf
/// as `svg_new` does: the return slot kept, then advanced to the path.
fn svg_zeroes(ix: &Index<'_>, func: usize) -> Vec<usize> {
   const HEAD: usize = 24;
   let out = ix.isa.sret();
   let Ok(func) = ix.func(func) else {
      return Vec::new();
   };
   let steps = func.head(HEAD);
   let Some(kept) = steps.iter().find_map(|step| {
      match step.op {
         Op::Move { dst, src } if src == out => Some(dst),
         _ => None,
      }
   }) else {
      return Vec::new();
   };
   let Some(path) = steps.iter().find_map(|step| {
      match step.op {
         Op::Offset { reg, base, offset } if reg == out && base == out && offset >= 8 => {
            Some(offset)
         },
         _ => None,
      }
   }) else {
      return Vec::new();
   };
   steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Store {
               value,
               base,
               offset,
               size: 4,
            } if base == kept && ix.isa.is_zero(value) && (4..path).contains(&offset) => {
               usize::try_from(offset).ok()
            },
            _ => None,
         }
      })
      .collect()
}

/// `(push_svg, color)` after the `svg_new` call at `site` in `steps`: where a
/// `1` was stored in the leaf, and the next call taking a stack address
/// second, the leaf or the copy callers move it to.
fn leaf_push(ix: &Index<'_>, steps: &[Step], site: usize, new: usize) -> Option<(usize, usize)> {
   let isa = ix.isa;
   let leaf_arg = isa.arg(1)?;
   let regs = regs_of(ix, steps);
   let at = steps
      .iter()
      .position(|step| step.at == site && step.op == Op::Call(new))?;
   let Val::Stack(leaf) = regs[at][usize::from(isa.sret())] else {
      return None;
   };
   let mut tag = None;
   for (index, step) in steps.iter().enumerate().skip(at + 1).take(PUSH_REACH) {
      let regs = &regs[index];
      let stack = |base: Reg| {
         match regs[usize::from(base)] {
            Val::Stack(sp) => Some(sp),
            _ => None,
         }
      };
      let is_one = |reg: Reg| regs[usize::from(reg)] == Val::Imm(1);
      match step.op {
         Op::Store {
            value,
            base,
            offset,
            size: 4,
         } if flow::imm_of(value, regs) == Some(1) => {
            tag = stack(base).map(|sp| sp + offset);
         },
         Op::StorePair {
            values,
            base,
            offset,
            size: 4,
         } => {
            if let Some(slot) = values.iter().position(|&reg| is_one(reg)) {
               tag = stack(base).map(|sp| sp + offset + 4 * slot.cast_signed());
            }
         },
         Op::Call(push) if matches!(regs[usize::from(leaf_arg)], Val::Stack(_)) => {
            return Some((push, usize::try_from(tag? - leaf).ok()?));
         },
         _ => {},
      }
   }
   None
}

/// The leaf's size: `push_svg` boxes it, allocating it with an alignment of 8,
/// itself or in the first function it calls, or in any it calls when
/// `outlined`.
fn leaf_size(ix: &Index<'_>, push: usize, color: usize, outlined: bool) -> Found<usize> {
   let isa = ix.isa;
   let (Some(first), Some(second)) = (isa.arg(0), isa.arg(1)) else {
      return Err("no argument registers".to_owned());
   };
   let push = ix.func(push)?;
   let callees = if outlined {
      push
         .flat_steps()
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Call(callee) => ix.func(callee).ok().map(|callee| callee.flat_steps()),
               _ => None,
            }
         })
         .collect::<Vec<_>>()
   } else {
      Vec::new()
   };
   let boxes = push.call(0).ok().map(|callee| callee.steps());
   let mut sizes = [Some(push.steps()), boxes]
      .into_iter()
      .flatten()
      .chain(callees)
      .flat_map(|steps| {
         let regs = regs_of(ix, &steps);
         steps
            .iter()
            .zip(&regs)
            .filter_map(|(step, regs)| {
               if !matches!(step.op, Op::Call(_)) {
                  return None;
               }
               let size = match (regs[usize::from(first)], regs[usize::from(second)]) {
                  (Val::Imm(8), Val::Imm(size)) | (Val::Imm(size), Val::Imm(8)) => size,
                  (Val::Imm(size), _) if aligns_by_8(ix, step) => size,
                  _ => return None,
               };
               usize::try_from(size)
                  .ok()
                  .filter(|&size| color + 8 <= size && size <= 0x100)
            })
            .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
   sizes.sort_unstable();
   sizes.dedup();
   match sizes[..] {
      [size] => Ok(size),
      [] => Err("node SVG leaf size not found".to_owned()),
      _ => Err(format!("node SVG leaf sizes {sizes:#x?}")),
   }
}

/// Whether `call` goes to an allocator that takes only the size, which 2.0.3
/// uses: a short function that passes alignment 8 to its failure path.
fn aligns_by_8(ix: &Index<'_>, call: &Step) -> bool {
   const SHORT: usize = 0x40;
   let (Op::Call(callee), Some(first)) = (call.op, ix.isa.arg(0)) else {
      return false;
   };
   let Some(callee) = ix.func(callee).ok().filter(|callee| callee.size() <= SHORT) else {
      return false;
   };
   let steps = callee.steps();
   steps
      .iter()
      .zip(&regs_of(ix, &steps))
      .any(|(step, regs)| matches!(step.op, Op::Call(_)) && regs[usize::from(first)] == Val::Imm(8))
}

/// Discord's node text: a node of its own, colored, holding a text child.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct NodeText {
   /// `node_new() -> node`, taking nothing.
   pub new:   usize,
   /// `text_color(node, rgba: u32) -> node`, `0xRRGGBBAA` as GPUI's `rgba`.
   pub color: usize,
   /// `push_text(node, &text) -> node`, moving a 24-byte `SmolStr` in.
   pub push:  usize,
}

/// The typography of the author's name in message headers.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NameStyle {
   /// `typography(node, style: u32) -> node`, setting the font, size, weight
   /// and line height of Discord's text style `style`.
   pub typography:  usize,
   /// The name's text style, before a setting adds to it for bolder names.
   pub style:       u32,
   /// How Discord's zoom applies to a size.
   pub scale:       Scale,
   /// `line_height(node, px: f32) -> node`.
   pub line_height: usize,
   /// The name's line height before `scale`, in px.
   pub height:      f32,
}

/// The header name producers whose fourth argument is the name's color, an
/// `Option<Hsla>`: a `u32` tag, then four `f32`s.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NameColor {
   pub producers: Vec<usize>,
}

/// Locates [`NameColor`]: the producers that read the tag at the start of
/// what their fourth argument points to, arm64 stepping past it to the color
/// with the same load.
pub fn name_color(ix: &Index<'_>, header: &MessageHeader) -> Found<NameColor> {
   const REACH: usize = 0x100;
   let color = ix.isa.arg(3).ok_or("no fourth argument register")?;
   let mut producers = header
      .sites
      .iter()
      .filter_map(|site| site.producer)
      .collect::<Vec<_>>();
   producers.sort_unstable();
   producers.dedup();
   producers.retain(|&producer| {
      let Ok(func) = ix.func(producer) else {
         return false;
      };
      let flat = func.flat_steps();
      let mut tagged = false;
      flow::follow(ix.isa, &flat[..flat.len().min(REACH)], color, |step, holds| {
         if let Op::CmpMem {
            base,
            offset: 0,
            size: 1 | 4,
            value: 0,
         }
         | Op::Load {
            base,
            offset: 0,
            size: 1 | 4,
            ..
         } = step.op
         {
            tagged |= holds(base);
         }
         if let Native::Arm64(Insn::Writeback {
            rn,
            imm: 4,
            load: true,
            ..
         }) = step.native
         {
            tagged |= holds(rn);
         }
      });
      tagged
   });
   if producers.is_empty() {
      return Err("no header name producer reads a color tag".into());
   }
   Ok(NameColor { producers })
}

/// The functions holding the header name calls.
fn builders(header: &MessageHeader) -> Vec<usize> {
   let mut builders = header
      .sites
      .iter()
      .map(|site| site.builder)
      .collect::<Vec<_>>();
   builders.sort_unstable();
   builders.dedup();
   builders
}

/// The registers `step` reads.
fn reads(ix: &Index<'_>, step: &Step) -> u32 {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      InstructionInfoFactory,
      OpAccess,
   };
   let bit = |reg: Reg| 1_u32 << reg;
   if let Native::X86(_) = step.native {
      let Some(code) = ix.image.read(step.at, usize::from(step.len)) else {
         return u32::MAX;
      };
      let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
      let mut factory = InstructionInfoFactory::new();
      return factory
         .info(&insn)
         .used_registers()
         .iter()
         .filter(|used| {
            matches!(
               used.access(),
               OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite
            )
         })
         .filter_map(|used| {
            let full = used.register().full_register();
            if !full.is_gpr64() {
               return None;
            }
            Reg::try_from(full.number()).ok().map(bit)
         })
         .fold(0, |mask, reg| mask | reg);
   }
   match step.op {
      Op::Move { src, .. } => bit(src),
      Op::Offset { base, .. }
      | Op::Load { base, .. }
      | Op::LoadPair { base, .. }
      | Op::CmpMem { base, .. }
      | Op::TestMem { base, .. }
      | Op::Atomic { base, .. }
      | Op::VecLoad { base, .. }
      | Op::VecStore { base, .. }
      | Op::VecLoadPair { base, .. }
      | Op::VecStorePair { base, .. }
      | Op::Store {
         value: Value::Imm(_),
         base,
         ..
      } => bit(base),
      Op::Store {
         value: Value::Reg(value),
         base,
         ..
      } => bit(base) | bit(value),
      Op::StorePair {
         values: [first, second],
         base,
         ..
      } => bit(base) | bit(first) | bit(second),
      Op::LoadIndexed { base, index, .. } => bit(base) | bit(index),
      Op::Cmp { reg, .. } => bit(reg),
      Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Addr { .. } | Op::Imm { .. }
      | Op::SetCond { .. } | Op::Ret => 0,
      Op::Select { if_true, if_false, .. } => bit(if_true) | bit(if_false),
      Op::Test { lhs, rhs, .. } | Op::Logic { lhs, src: rhs, .. } => {
         match rhs {
            Value::Reg(reg) => bit(lhs) | bit(reg),
            Value::Imm(_) => bit(lhs),
         }
      },
      Op::LogicMem { dst, base, .. } => bit(dst) | bit(base),
      Op::Global { .. } | Op::VecGlobal { .. } | Op::Other => u32::MAX,
   }
}

/// Whether `steps` read `reg` before their first call.
fn reads_before_call(ix: &Index<'_>, steps: &[Step], reg: Reg) -> bool {
   steps
      .iter()
      .take_while(|step| !flow::calls(step))
      .any(|step| reads(ix, step) & 1 << reg != 0)
}

/// Whether `func` calls or leaves before reading an argument register.
pub(crate) fn takes_nothing(ix: &Index<'_>, func: usize) -> bool {
   const HEAD: usize = 8;
   let args = (0..4)
      .filter_map(|index| ix.isa.arg(index))
      .fold(0_u32, |mask, reg| mask | 1 << reg);
   let Ok(func) = ix.func(func) else {
      return false;
   };
   for step in func.head(HEAD) {
      if flow::calls(&step) || matches!(step.op, Op::Jump(_) | Op::Ret) {
         return true;
      }
      if reads(ix, &step) & args != 0 {
         return false;
      }
   }
   false
}

/// Whether `func` converts its second argument into a stack slot with its
/// first call and sets the node's color from that slot with its second, as
/// the child pushes convert their argument before pushing it. The convert
/// returns through the hidden return pointer, which arm64 passes apart from
/// the arguments.
fn converts_color(ix: &Index<'_>, func: usize, push_child: usize) -> bool {
   let isa = ix.isa;
   let (Some(first), Some(color)) = (isa.arg(0), isa.arg(1)) else {
      return false;
   };
   let Ok(func) = ix.func(func) else {
      return false;
   };
   let steps = func.flat_steps();
   let mut calls = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      match step.op {
         Op::Call(callee) => calls.push((at, callee)),
         Op::Jump(target) if !(func.start..func.end).contains(&target) => {
            calls.push((at, target));
            break;
         },
         Op::Ret => break,
         _ => {},
      }
   }
   let [(convert, _), (set, callee)] = calls.as_slice() else {
      return false;
   };
   if *callee == push_child {
      return false;
   }
   let into_arg = if isa.sret() == first { color } else { first };
   let regs = regs_of(ix, &steps);
   let into = regs[*convert][usize::from(isa.sret())];
   // From build 101557 a text setter has the same shape, handing its setter
   // a callback third.
   let handed_code = isa
      .arg(2)
      .is_some_and(|third| matches!(regs[*set][usize::from(third)], Val::Addr(_)));
   carries(isa, &steps, *convert, color, into_arg)
      && matches!(into, Val::Stack(_))
      && regs[*set][usize::from(color)] == into
      && !handed_code
}

/// The node kind `steps` hand `push` in `kind_arg`, read where they call it
/// since arm64 loads its page and offset apart.
fn passed_kind(ix: &Index<'_>, steps: &[Step], push: usize, kind_arg: Reg) -> Option<usize> {
   steps
      .iter()
      .zip(regs_of(ix, steps))
      .find_map(|(step, regs)| {
         match (step.op, regs[usize::from(kind_arg)]) {
            (Op::Call(target) | Op::Jump(target), Val::Addr(kind)) if target == push => Some(kind),
            _ => None,
         }
      })
}

/// The call in `steps`, `child_node`'s head, pushing the child it tagged on
/// the stack.
fn child_push<'ix>(ix: &'ix Index<'_>, steps: &[Step]) -> Found<Func<'ix>> {
   let child = ix.isa.arg(1).ok_or("no argument registers")?;
   let push = steps
      .iter()
      .zip(regs_of(ix, steps))
      .find_map(|(step, regs)| {
         match (step.op, regs[usize::from(child)]) {
            (Op::Call(push) | Op::Jump(push), Val::Stack(_)) => Some(push),
            _ => None,
         }
      })
      .ok_or("child_node pushes no child")?;
   ix.func(push)
}

/// The `push_text` among `pushes`, each `(start, size, whether it passes
/// child_node's own kind)`; `kindless` builds push with no node kind.
fn pick_push(pushes: &[(usize, usize, bool)], kindless: bool) -> Found<usize> {
   let owns = pushes
      .iter()
      .filter(|&&(_, _, own)| own)
      .map(|&(push, ..)| push)
      .collect::<Vec<_>>();
   let sized = |size: usize| pushes.iter().filter(|&&(_, other, _)| other == size).count();
   // 100825 builds keep a copy of the push and its kind per crate, and none
   // in child_node's: any copy works as long as they are all the one function.
   if owns.is_empty() && pushes.windows(2).all(|pair| pair[0].1 == pair[1].1) {
      pushes
         .first()
         .map(|&(push, ..)| push)
         .ok_or_else(|| "node push_text matched 0 times".to_owned())
   } else if kindless {
      // From 101557 the copies are the size most pushes share.
      let most = pushes.iter().map(|&(_, size, _)| sized(size)).max().unwrap_or(0);
      let mut copies = pushes
         .iter()
         .filter(|&&(_, size, _)| most >= 2 && sized(size) == most)
         .map(|&(push, size, _)| (size, push))
         .collect::<Vec<_>>();
      copies.dedup_by_key(|&mut (size, _)| size);
      Ok(one("node push_text", &copies)?.1)
   } else {
      one("node push_text", &owns)
   }
}

/// Locates [`NodeText`] from the header builders `header` found.
///
/// `child_node` tags its child 0 and pushes it with one call; the text push
/// tags its `SmolStr` 1 and pushes it with that same call, passing the same
/// node kind or a copy of it. Every node the builders make opens a chain with
/// `node_new`, which reads no argument, and each builder colors its timestamp
/// with `text_color`.
pub fn node_text(ix: &Index<'_>, header: &MessageHeader) -> Found<NodeText> {
   const HEAD: usize = 24;
   const CHILD_HEAD: usize = 40;
   let isa = ix.isa;
   let (Some(node), Some(text_arg), Some(kind_arg)) = (isa.arg(0), isa.arg(1), isa.arg(2)) else {
      return Err("no argument registers".to_owned());
   };
   let child_node = ix.func(header.child_node)?;
   // arm64 builds pass the kind from an outlined stub both pushes share.
   let head = |func: &Func<'_>| {
      let mut steps = func.leaf_steps();
      steps.truncate(HEAD);
      steps
   };
   // macOS x86-64 101557 copies the child twice before pushing it.
   let mut child_head = child_node.leaf_steps();
   child_head.truncate(CHILD_HEAD);
   let push_child = child_push(ix, &child_head)?;
   let kind_of = |steps: &[Step]| passed_kind(ix, steps, push_child.start, kind_arg);
   // From build 101557 the push is no longer generic over the node kind.
   let child_kind = kind_of(&child_head);
   // (push, its size, whether it passes child_node's own kind rather than a
   // copy)
   let pushes = push_child
      .flat_callers()
      .iter()
      .filter_map(|func| {
         let steps = head(func);
         let regs = regs_of(ix, &steps);
         let tags_text = steps.iter().zip(&regs).any(|(step, regs)| {
            let Op::Store {
               value,
               base,
               offset,
               size: 4,
            } = step.op
            else {
               return false;
            };
            // arm64 101557 tags the text at an offset from the stack pointer.
            let at_slot = offset == 0 || child_kind.is_none() && base == isa.sp();
            at_slot
               && flow::imm_of(value, regs) == Some(1)
               && matches!(regs[usize::from(base)], Val::Stack(_))
         });
         let kind = kind_of(&steps);
         // Without a kind, the copies of `push_text` are the pushes reading
         // the text from their second argument before any call.
         let (own, copy) = match (kind, child_kind) {
            (Some(kind), Some(child_kind)) => {
               (kind == child_kind, same_kind(ix, kind, child_kind))
            },
            (None, None) => (false, reads_before_call(ix, &steps, text_arg)),
            _ => (false, false),
         };
         (tags_text && (own || copy)).then_some((
            func.start,
            func.end - func.start,
            own,
         ))
      })
      .collect::<Vec<_>>();
   let push = pick_push(&pushes, child_kind.is_none())?;

   let builders = builders(header);
   let ret = isa.ret();
   let mut opens = Vec::<usize>::new();
   let mut colors = Vec::<(usize, usize)>::new();
   for &builder in &builders {
      let steps = ix.func(builder)?.flat_steps();
      for (at, step) in steps.iter().enumerate() {
         let Op::Call(target) = step.op else {
            continue;
         };
         let next = (at + 1..steps.len()).find(|&index| flow::calls(&steps[index]));
         if next.is_some_and(|next| carries(isa, &steps[at + 1..], next - at - 1, ret, node))
            && takes_nothing(ix, target)
         {
            opens.push(target);
         }
         if converts_color(ix, target, push_child.start) {
            colors.push((target, builder));
         }
      }
   }
   // The builders open more nodes than anything else they chain from.
   let count = |func: usize| opens.iter().filter(|&&open| open == func).count();
   let most = opens.iter().map(|&func| count(func)).max().unwrap_or(0);
   let news = opens
      .iter()
      .copied()
      .filter(|&func| most >= 2 && count(func) == most)
      .collect::<Vec<_>>();
   let new = only(news, "node_new")?;
   // Each header colors its timestamp; other colors are set by one builder.
   colors.sort_unstable();
   colors.dedup();
   let shared = colors
      .iter()
      .map(|&(func, _)| func)
      .filter(|&func| colors.iter().filter(|&&(other, _)| other == func).count() == builders.len())
      .collect::<Vec<_>>();
   let color = only(shared, "node text_color")?;
   Ok(NodeText { new, color, push })
}

/// Whether node kinds `first` and `second` are copies of one function. arm64
/// copies outline different instructions, so there they match when they
/// make the same calls before returning.
fn same_kind(ix: &Index<'_>, first: usize, second: usize) -> bool {
   if !matches!(ix.isa, Isa::Aarch64) {
      return rows::same_code(ix, first, second);
   }
   let calls_of = |start: usize| {
      let steps = ix.func(start).ok()?.flat_steps();
      let end = steps.iter().position(|step| step.op == Op::Ret)?;
      Some(
         steps[..end]
            .iter()
            .filter_map(|step| {
               match step.op {
                  Op::Call(target) => Some(target),
                  _ => None,
               }
            })
            .collect::<Vec<_>>(),
      )
   };
   calls_of(first).is_some_and(|calls| !calls.is_empty() && Some(calls) == calls_of(second))
}

/// How Discord applies its zoom to a size in px.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Scale {
   /// `scale(px: f32) -> f32`.
   Call(usize),
   /// The same steps inlined at each size, as 2.0.101557 does: `px *
   /// read(first)`, then times `read(second)` unless `skip_second()` answers
   /// true. `read(setting: *const _) -> f32` reads a float setting and
   /// `skip_second() -> bool` takes nothing.
   Inline {
      skip_second: usize,
      read:        usize,
      first:       usize,
      second:      usize,
   },
}

/// Locates [`NameStyle`] in the header builders or the calls they make.
///
/// The name builder picks its style as `reg += style; arg1 = reg; call
/// typography`, then sets the line height by loading the height, scaling it
/// ([`Scale`]) and calling `line_height`.
pub fn name_style(ix: &Index<'_>, header: &MessageHeader) -> Found<NameStyle> {
   let mut funcs = builders(header);
   for builder in builders(header) {
      funcs.extend(ix.func(builder)?.calls());
   }
   funcs.sort_unstable();
   funcs.dedup();
   let mut styles = funcs
      .into_iter()
      .filter_map(|func| styles_name(ix, func))
      .collect::<Vec<_>>();
   styles.sort_by_key(|style| style.typography);
   styles.dedup();
   one("name style", &styles)
}

/// The [`NameStyle`] `func` sets on a node, if it styles one as a name.
fn styles_name(ix: &Index<'_>, func: usize) -> Option<NameStyle> {
   const HEIGHT: usize = 48;
   let steps = ix.func(func).ok()?.steps();
   (0..steps.len()).find_map(|at| {
      let (style, call) = added_style(ix, &steps, at).or_else(|| helper_style(ix, &steps, at))?;
      let Op::Call(typography) = steps[call].op else {
         return None;
      };
      let after = &steps[call + 1..steps.len().min(call + HEIGHT - 1)];
      let (scale, height, rest) = called_scale(ix, after).or_else(|| inlined_scale(ix, after))?;
      let line_height = rest.iter().find_map(|step| {
         match step.op {
            Op::Call(callee) => Some(callee),
            _ => None,
         }
      })?;
      Some(NameStyle {
         typography,
         style,
         scale,
         line_height,
         height,
      })
   })
}

/// `reg += style; arg1 = reg; call typography` at `at`: the style and the
/// call's index.
fn added_style(ix: &Index<'_>, steps: &[Step], at: usize) -> Option<(u32, usize)> {
   const PICK: usize = 12;
   let arg1 = ix.isa.arg(1)?;
   let Op::Offset { reg, base, offset } = steps[at].op else {
      return None;
   };
   let style = u32::try_from(offset).ok().filter(|&style| style < 0x100)?;
   if reg != base || reg == ix.isa.sp() {
      return None;
   }
   let window = &steps[at + 1..steps.len().min(at + PICK)];
   let call = window
      .iter()
      .position(|step| matches!(step.op, Op::Call(_)))?;
   window[..call]
      .iter()
      .any(|step| {
         step.op
            == Op::Move {
               dst: arg1,
               src: reg,
            }
      })
      .then_some((style, at + 1 + call))
}

/// macOS x86-64 2.0.101557 outlines the add into `style(bold) = bold +
/// style`, spills its answer and reloads it into `arg1` right before `call
/// typography`: the style and the call's index.
fn helper_style(ix: &Index<'_>, steps: &[Step], at: usize) -> Option<(u32, usize)> {
   const SPILL: usize = 3;
   const RELOAD: usize = 40;
   const SHORT: usize = 16;
   let (arg0, arg1, ret) = (ix.isa.arg(0)?, ix.isa.arg(1)?, ix.isa.ret());
   let Op::Call(helper) = steps[at].op else {
      return None;
   };
   let helper = ix
      .func(helper)
      .ok()
      .filter(|helper| helper.size() <= SHORT)?;
   let style = helper.steps().iter().find_map(|step| {
      match step.op {
         Op::Offset { reg, base, offset } if reg == ret && base == arg0 => {
            u32::try_from(offset).ok().filter(|&style| style < 0x100)
         },
         _ => None,
      }
   })?;
   let (spill, slot) = steps[at + 1..steps.len().min(at + 1 + SPILL)]
      .iter()
      .find_map(|step| {
         match step.op {
            Op::Store {
               value: Value::Reg(value),
               base,
               offset,
               size: 4,
            } if value == ret => Some((base, offset)),
            _ => None,
         }
      })?;
   let reloads = &steps[at + 1..steps.len().min(at + RELOAD)];
   let load = reloads.iter().position(|step| {
      step.op
         == Op::Load {
            reg:    arg1,
            base:   spill,
            offset: slot,
            size:   4,
         }
   })?;
   matches!(reloads.get(load + 1)?.op, Op::Call(_)).then_some((style, at + 2 + load))
}

/// A line height in px between 8 and 64 at `target`.
fn height_at(ix: &Index<'_>, target: usize) -> Option<f32> {
   let height = f32::from_le_bytes(ix.image.read(target, 4)?.try_into().ok()?);
   (8.0..=64.0).contains(&height).then_some(height)
}

/// `scale` called on a loaded height, and the steps after the call.
fn called_scale<'st>(ix: &Index<'_>, after: &'st [Step]) -> Option<(Scale, f32, &'st [Step])> {
   after.windows(2).enumerate().find_map(|(load, pair)| {
      let (
         Op::Global {
            target,
            store: false,
         },
         Op::Call(scale),
      ) = (pair[0].op, pair[1].op)
      else {
         return None;
      };
      Some((
         Scale::Call(scale),
         height_at(ix, target)?,
         &after[load + 2..],
      ))
   })
}

/// [`Scale::Inline`] applied to a height, and the steps after it: `call
/// skip_second`, `arg0 = first; call read`, a multiply by the height, then
/// `arg0 = second; call read` behind a branch.
fn inlined_scale<'st>(ix: &Index<'_>, after: &'st [Step]) -> Option<(Scale, f32, &'st [Step])> {
   const NEAR: usize = 8;
   let arg0 = ix.isa.arg(0)?;
   let setting = |steps: &[Step]| {
      steps.windows(2).enumerate().find_map(|(at, pair)| {
         match (pair[0].op, pair[1].op) {
            (Op::Addr { reg, target }, Op::Call(read)) if reg == arg0 => {
               Some((at + 2, target, read))
            },
            _ => None,
         }
      })
   };
   let near = |from: usize| &after[from.min(after.len())..after.len().min(from + NEAR)];
   (0..after.len()).find_map(|at| {
      let (used, first, read) = setting(&after[at..after.len().min(at + 2)])?;
      let skip_second = after[at.saturating_sub(NEAR)..at]
         .iter()
         .rev()
         .find_map(|step| {
            match step.op {
               Op::Call(callee) => Some(callee),
               _ => None,
            }
         })?;
      let rest = at + used;
      let height = near(rest).iter().find_map(|step| {
         match step.op {
            Op::Global {
               target,
               store: false,
            } => height_at(ix, target),
            _ => None,
         }
      })?;
      let (used, second, again) = setting(near(rest))?;
      (again == read).then_some((
         Scale::Inline {
            skip_second,
            read,
            first,
            second,
         },
         height,
         &after[rest + used..],
      ))
   })
}
