//! Discord's `badge::native::TextBadge`, the small labelled pill of the
//! "New" and "Live" badges.
//!
//! A plain `RenderOnce` struct rather than a hosted component, with no
//! setters: callers write its fields. Its `into_any_element` stores the type
//! name for GPUI's generic component element, and `TextBadge::new` taking a
//! `SharedString` is a leaf moving the label in and clearing the rest. The
//! "Live" badge's helper calls `new` under a caller of `into_any_element`.
//! The arm64 2498 builds inline `new` into every caller, which then have
//! none to call.

use crate::{
   Found,
   index::{
      Index,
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
      hosted::inlined,
      regs_of,
   },
};

const NAMES: [&[u8]; 2] =
   [b"leyline::badge::native::TextBadge", b"mana_html::badge::native::TextBadge"];
/// How far under a caller of `into_any_element` `new` sits: the "Live" badge
/// builds through a helper of its own.
const DEPTH: usize = 2;
/// More steps than a leaf filling six fields takes.
const LEAF_STEPS: usize = 24;
/// A `SharedString`'s size.
const SHARED_STRING: isize = 24;

/// Where Discord builds a `TextBadge` and its fields. Each color is an
/// `Option<u32>`: a `u32` tag (1 for `Some`) and then the color as
/// `0xRRGGBBAA`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TextBadge {
   /// `TextBadge::new(sret, &SharedString)`, moving the label in.
   pub new:        usize,
   /// `into_any_element(sret, &mut TextBadge, &Location)`, moving the badge.
   pub into_any:   usize,
   pub size:       usize,
   /// The label, a `SharedString`.
   pub text:       usize,
   /// The fill, the theme's when `None`.
   pub background: usize,
   /// The label's color, white when `None`.
   pub text_color: usize,
   /// An `Option<u8>` corner style, the theme's radius when `None`.
   pub corners:    usize,
   /// The byte `new` stores in `corners` for `None`.
   pub no_corners: u8,
}

/// A field a leaf builder writes into its return slot.
#[derive(Clone, Copy, Debug)]
struct Field {
   offset: isize,
   size:   u8,
   /// The constant stored, where it is one.
   value:  Option<u64>,
   /// Where in its argument the value was loaded from, for a copy.
   copied: Option<isize>,
}

/// The badge's builders and layout, or `None` on a build that inlines
/// `new`.
pub fn text_badge(ix: &Index<'_>) -> Found<Option<TextBadge>> {
   let into_any = into_any(ix)?;
   let pages = ix.func(into_any)?.flat_callers();
   let mut news = Vec::new();
   let mut fills = Vec::new();
   let mut forwards = Vec::new();
   for page in pages.iter() {
      let steps = page.flat_steps();
      let regs = regs_of(ix, &steps);
      let Some(end) = steps.iter().position(|step| step.op == Op::Call(into_any)) else {
         continue;
      };
      let mut found = Vec::new();
      let mut callees = steps[..end]
         .iter()
         .filter_map(|step| if let Op::Call(callee) = step.op { Some(callee) } else { None })
         .collect::<Vec<_>>();
      for _ in 0..DEPTH {
         let mut next = Vec::new();
         for callee in callees {
            match layout(ix, callee) {
               Some(layout) => found.push((callee, layout)),
               None => {
                  if let Ok(func) = ix.func(callee) {
                     next.extend(func.calls());
                  }
               },
            }
         }
         callees = next;
      }
      news.extend(found);
      if let Some(arg) = forwarded(ix, &steps[..end]) {
         for caller in page.flat_callers().iter() {
            let steps = caller.flat_steps();
            let regs = regs_of(ix, &steps);
            if let Some(end) = steps.iter().position(|step| step.op == Op::Call(page.start)) {
               forwards.push((steps, regs, end, arg));
            }
         }
      }
      fills.push((steps, regs, end));
   }
   news.sort_unstable_by_key(|(new, _)| *new);
   news.dedup_by_key(|(new, _)| *new);
   let [(new, layout)] = news[..] else {
      if news.is_empty()
         && fills
            .iter()
            .any(|(steps, regs, end)| cleared(ix, steps, regs, *end))
      {
         return Ok(None);
      }
      return Err(format!("{} TextBadge::new candidates", news.len()));
   };
   let this = ix.isa.slot_arg(0).ok_or("no into_any_element argument register")?;
   let mut background = fills
      .iter()
      .map(|(steps, regs, end)| (steps, regs, end, this))
      .chain(forwards.iter().map(|(steps, regs, end, arg)| (steps, regs, end, *arg)))
      .filter_map(|(steps, regs, end, badge)| filled(ix, steps, regs, *end, badge, layout.colors))
      .collect::<Vec<_>>();
   if background.is_empty() {
      background = set_colors(ix, new, layout.colors)?;
   }
   let background = crate::only(background, "TextBadge background")?;
   let text_color = layout
      .colors
      .into_iter()
      .find(|&color| color != background)
      .ok_or("TextBadge colors overlap")?;
   Ok(Some(TextBadge {
      new,
      into_any,
      size: layout.size,
      text: layout.text,
      background,
      text_color,
      corners: layout.corners,
      no_corners: layout.no_corners,
   }))
}

/// The function storing the type name for the generic component element,
/// where the other users of the name pass it on.
fn into_any(ix: &Index<'_>) -> Found<usize> {
   let found = NAMES
      .into_iter()
      .flat_map(|name| ix.text(name))
      .flat_map(|hit| {
         ix.loaders(hit..hit + 1)
            .iter()
            .filter(|func| inlined(ix, func, hit))
            .map(|func| func.start)
            .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
   crate::only(found, "TextBadge::into_any_element")
}

#[derive(Clone, Copy, Debug)]
struct Layout {
   size:       usize,
   text:       usize,
   colors:     [usize; 2],
   corners:    usize,
   no_corners: u8,
}

/// The layout `addr` fills, when it is `TextBadge::new`: a leaf that copies
/// one `SharedString` from its argument and clears two `u32` tags and one
/// byte.
fn layout(ix: &Index<'_>, addr: usize) -> Option<Layout> {
   let steps = ix.func(addr).ok()?.flat_steps();
   if steps.len() > LEAF_STEPS
      || steps.iter().any(flow::calls)
      || !steps.iter().any(|step| step.op == Op::Ret)
   {
      return None;
   }
   let fields = fields(ix, &steps)?;
   let offset = |field: &Field| usize::try_from(field.offset).ok();
   let colors = fields
      .iter()
      .filter(|field| field.size == 4 && field.value == Some(0))
      .map(offset)
      .collect::<Option<Vec<_>>>()?;
   let [first, second] = colors[..] else {
      return None;
   };
   let [corners] = fields.iter().filter(|field| field.size == 1).collect::<Vec<_>>()[..] else {
      return None;
   };
   let mut texts = fields
      .iter()
      .filter_map(|field| Some(field.offset - field.copied?))
      .collect::<Vec<_>>();
   texts.dedup();
   let [text] = texts[..] else {
      return None;
   };
   let copied = fields
      .iter()
      .filter(|field| field.copied.is_some())
      .map(|field| field.copied.unwrap_or(0) + isize::from(field.size))
      .max()?;
   if copied > SHARED_STRING {
      return None;
   }
   let end = fields
      .iter()
      .filter_map(|field| Some(offset(field)? + usize::from(field.size)))
      .max()?;
   Some(Layout {
      size: end.next_multiple_of(8),
      text: usize::try_from(text).ok()?,
      colors: [first.min(second), first.max(second)],
      corners: offset(corners)?,
      no_corners: u8::try_from(corners.value?).ok()?,
   })
}

/// The stores a leaf makes into its return slot, with x86 `and [m], 0`
/// clears, and where each copied value came from in its first argument.
fn fields(ix: &Index<'_>, steps: &[Step]) -> Option<Vec<Field>> {
   let slot = ix.isa.slot()?;
   let arg = ix.isa.slot_arg(0)?;
   let regs = regs_of(ix, steps);
   let mut bases = 1u32 << slot;
   let mut loaded: [Option<isize>; 32] = [None; 32];
   let mut fields = Vec::new();
   for (step, regs) in steps.iter().zip(&regs) {
      let held = |reg: Reg| bases & 1 << reg != 0;
      if let Some((base, offset, size)) = clears(ix, step)
         && held(base)
      {
         fields.push(Field {
            offset,
            size,
            value: Some(0),
            copied: None,
         });
      }
      match step.op {
         Op::Store {
            value,
            base,
            offset,
            size,
         } if held(base) => {
            let copied = match value {
               Value::Reg(reg) => loaded[usize::from(reg)],
               Value::Imm(_) => None,
            };
            fields.push(Field {
               offset,
               size,
               value: constant(ix, value, regs),
               copied,
            });
         },
         Op::Move { dst, src } if held(src) => bases |= 1 << dst,
         _ => {},
      }
      for (reg, from) in loaded.iter_mut().enumerate() {
         if step.writes & 1 << reg != 0 {
            *from = None;
         }
      }
      if let Op::Load {
         reg,
         base,
         offset,
         ..
      } = step.op
         && base == arg
      {
         loaded[usize::from(reg)] = Some(offset);
      }
   }
   Some(fields)
}

fn constant(ix: &Index<'_>, value: Value, regs: &Regs) -> Option<u64> {
   match value {
      Value::Reg(reg) if ix.isa.zero() == Some(reg) => Some(0),
      value => flow::imm_of(value, regs),
   }
}

/// Whether a caller clears the badge's two color tags itself between its
/// last call and `into_any_element` at `end`: the work of an inlined `new`.
fn cleared(ix: &Index<'_>, steps: &[Step], regs: &[Regs], end: usize) -> bool {
   let Some(arg) = ix.isa.slot_arg(0) else {
      return false;
   };
   let Val::Stack(badge) = regs[end][usize::from(arg)] else {
      return false;
   };
   let from = steps[..end]
      .iter()
      .rposition(flow::calls)
      .map_or(0, |at| at + 1);
   let tags = steps[from..end]
      .iter()
      .zip(&regs[from..end])
      .filter(|(step, regs)| {
         matches!(step.op, Op::Store { value, base, offset, size: 4 }
            if constant(ix, value, regs) == Some(0)
               && matches!(regs[usize::from(base)], Val::Stack(at) if at + offset >= badge))
      })
      .count();
   tags >= 2
}

/// The argument a small wrapper passes on as `into_any_element`'s badge at
/// the end of `steps`. macOS arm64 builds since 2.0.101557 fill the badge in
/// the wrapper's callers.
fn forwarded(ix: &Index<'_>, steps: &[Step]) -> Option<Reg> {
   const MOST: usize = 24;
   let this = ix.isa.slot_arg(0)?;
   if steps.len() > MOST {
      return None;
   }
   let mut origin: [Option<Reg>; 32] = std::array::from_fn(|reg| Reg::try_from(reg).ok());
   for step in steps {
      match step.op {
         Op::Move { dst, src } => origin[usize::from(dst)] = origin[usize::from(src)],
         _ if flow::calls(step) => return None,
         _ => {
            for (reg, held) in origin.iter_mut().enumerate() {
               if step.writes & 1 << reg != 0 {
                  *held = None;
               }
            }
         },
      }
   }
   let arg = origin[usize::from(this)]?;
   (0..8).filter_map(|at| ix.isa.arg(at)).find(|&reg| reg == arg)
}

/// The colors set to `Some` on a badge straight from `new` by a setter leaf
/// (`self` in the first argument, the color after it), which macOS x86-64
/// builds since 2.0.101557 keep as functions of their own.
fn set_colors(ix: &Index<'_>, new: usize, colors: [usize; 2]) -> Found<Vec<usize>> {
   let (Some(slot), Some(this)) = (ix.isa.slot(), ix.isa.slot_arg(0)) else {
      return Err("no TextBadge setter argument registers".to_owned());
   };
   let mut set = Vec::new();
   for page in ix.func(new)?.flat_callers().iter() {
      let steps = page.flat_steps();
      let regs = regs_of(ix, &steps);
      let mut badge = None;
      for (step, regs) in steps.iter().zip(&regs) {
         let Op::Call(target) = step.op else {
            continue;
         };
         if target == new {
            badge = Some(regs[usize::from(slot)]).filter(|val| matches!(val, Val::Stack(_)));
            continue;
         }
         if badge.is_none() || badge != Some(regs[usize::from(this)]) {
            continue;
         }
         let Some(body) = ix.x86_leaf(target) else {
            continue;
         };
         set.extend(body.iter().filter_map(|step| {
            let Op::Store {
               value: Value::Imm(1),
               base,
               offset,
               size: 4,
            } = step.op
            else {
               return None;
            };
            colors
               .into_iter()
               .find(|&color| base == this && usize::try_from(offset) == Ok(color))
         }));
         badge = None;
      }
   }
   set.sort_unstable();
   set.dedup();
   Ok(set)
}

/// The color tag a caller sets to `Some` right before handing the badge to
/// `into_any_element` at `end`, when it sets only that one and leaves the
/// other `None`. Discord's "New" badge does, for its fill.
fn filled(
   ix: &Index<'_>,
   steps: &[Step],
   regs: &[Regs],
   end: usize,
   arg: Reg,
   colors: [usize; 2],
) -> Option<usize> {
   let Val::Stack(badge) = regs[end][usize::from(arg)] else {
      return None;
   };
   let from = steps[..end].iter().rposition(flow::calls).map_or(0, |at| at + 1);
   let mut some = Vec::new();
   for (step, regs) in steps[from..end].iter().zip(&regs[from..end]) {
      let stores = match step.op {
         Op::Store {
            value,
            base,
            offset,
            size,
         } => vec![(value, base, offset, size)],
         Op::StorePair {
            values,
            base,
            offset,
            size,
         } => {
            values
               .into_iter()
               .zip([0, isize::from(size)])
               .map(|(reg, at)| (Value::Reg(reg), base, offset + at, size))
               .collect()
         },
         _ => continue,
      };
      for (value, base, offset, size) in stores {
         let Val::Stack(at) = regs[usize::from(base)] else {
            continue;
         };
         let start = at + offset - badge;
         for color in colors {
            let tag = isize::try_from(color).ok()?;
            if start >= tag + 4 || start + isize::from(size) <= tag {
               continue;
            }
            // A wider store writes the color with the tag.
            if start != tag || size != 4 {
               return None;
            }
            match constant(ix, value, regs) {
               Some(0) => {},
               Some(1) => some.push(color),
               _ => return None,
            }
         }
      }
   }
   let [field] = some[..] else {
      return None;
   };
   Some(field)
}
