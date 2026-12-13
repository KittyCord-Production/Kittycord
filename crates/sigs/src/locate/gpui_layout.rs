//! [`GpuiLayout`], the GPUI and Mana structs the runtime builds by hand, read
//! off the builders [`crate::locate::gpui::gpui`] finds.

use std::collections::{
   HashMap,
   HashSet,
};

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
   layout,
   locate::{
      ARG,
      arg_offset,
      clears,
      copies,
      gpui::Gpui,
      off_stack,
      regs_of,
      seeded_steps,
   },
};

/// `StyleRefinement` field offsets, read by name from its derived `Debug`.
/// Edges are `[top, right, bottom, left]`, corners `[top_left, top_right,
/// bottom_right, bottom_left]` and sizes `[width, height]`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct StyleOffsets {
   /// `StyleRefinement` bytes, from `Interactivity::default`'s box.
   pub bytes:           usize,
   pub font_size:       usize,
   pub line_height:     usize,
   pub font_family:     usize,
   /// `Option<FontWeight>`, which builds from before it may not print.
   pub font_weight:     Option<usize>,
   pub text_color:      usize,
   pub white_space:     usize,
   /// `Option<FontStyle>`, one byte (`Italic` is 1). Builds from before it
   /// may not print it.
   #[serde(default)]
   pub font_style:      Option<usize>,
   /// `Option<UnderlineStyle>`, where it and its fields sit.
   #[serde(default)]
   pub underline:       Option<TextLine>,
   /// `Option<StrikethroughStyle>`, where it and its fields sit.
   #[serde(default)]
   pub strikethrough:   Option<TextLine>,
   pub flex_shrink:     usize,
   /// `Option<f32>`, which a build that does not print it leaves [`None`].
   #[serde(default)]
   pub flex_grow:       Option<usize>,
   pub opacity:         usize,
   pub background:      usize,
   pub border_color:    usize,
   pub overflow_x:      usize,
   /// `Option<bool>`: a box scrolling one axis keeps the other axis's wheel
   /// for its parents. Builds from before it may not print.
   pub restrict_scroll: Option<usize>,
   pub overflow_y:      usize,
   pub position:        usize,
   pub flex_wrap:       usize,
   pub display:         usize,
   pub flex_direction:  usize,
   pub align_items:     usize,
   pub align_self:      usize,
   pub justify_content: usize,
   /// `Option<CursorStyle>`, the pointer shown over the element.
   pub mouse_cursor:    usize,
   pub border_widths:   [usize; 4],
   pub corner_radii:    [usize; 4],
   pub padding:         [usize; 4],
   pub margin:          [usize; 4],
   pub inset:           [usize; 4],
   pub gap:             [usize; 2],
   pub size:            [usize; 2],
   pub min_size:        [usize; 2],
   pub max_size:        [usize; 2],
}

/// An underline or strikethrough in a `TextStyleRefinement`.
///
/// The field, and inside it the `thickness: Pixels`, the `color: Option<Hsla>`
/// and, for an underline, the `wavy: bool`. Writing all of them makes the
/// `Option` a `Some`, wherever its niche sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TextLine {
   pub at:        usize,
   pub thickness: usize,
   pub color:     usize,
   pub wavy:      Option<usize>,
}

impl TextLine {
   /// The byte past the last field written.
   const fn end(&self) -> usize {
      let thickness = self.thickness + 4;
      let color = self.color + 20;
      let wide = if thickness > color { thickness } else { color };
      let end = match self.wavy {
         Some(wavy) if wavy + 1 > wide => wavy + 1,
         _ => wide,
      };
      self.at + end
   }
}

/// `gpui::Div`: its size, `SmallVec<[AnyElement; 2]>` children, and boxed
/// `Interactivity`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct DivLayout {
   pub size:               usize,
   pub children:           usize,
   pub interactivity:      usize,
   pub interactivity_size: usize,
   /// Where the boxed `Interactivity` keeps its base `StyleRefinement` box,
   /// which `Div::style_mut` reads.
   pub base_style:         usize,
}

/// `mana_gpui::components::switch::Switch`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct SwitchLayout {
   pub size:        usize,
   pub label:       usize,
   pub description: usize,
   pub on_change:   usize,
}

/// `mana_gpui::components::button::Button`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ButtonLayout {
   pub size:     usize,
   pub on_click: usize,
   /// [`layout::SCRATCH_CAP`] when no store stands out, which the runtime
   /// skips.
   pub variant:  usize,
   /// The `ButtonSize` field, [`layout::SCRATCH_CAP`] like `variant`.
   pub scale:    usize,
}

/// What the settings page and accessories build by hand.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct GpuiLayout {
   pub style:  StyleOffsets,
   pub div:    DivLayout,
   pub switch: SwitchLayout,
   pub button: ButtonLayout,
}

/// `(step, arg0, arg1)` for each call made with constants in both of its
/// first argument registers, such as `alloc(size, align)`.
fn const_calls(ix: &Index<'_>, steps: &[Step], regs: &[Regs]) -> Vec<(usize, u64, u64)> {
   let (Some(first), Some(second)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Vec::new();
   };
   steps
      .iter()
      .enumerate()
      .filter(|&(_, step)| flow::calls(step))
      .filter_map(|(at, _)| {
         match (regs[at][usize::from(first)], regs[at][usize::from(second)]) {
            (Val::Imm(arg0), Val::Imm(arg1)) => Some((at, arg0, arg1)),
            _ => None,
         }
      })
      .collect()
}

/// The first 8-byte store of the value a call at `steps[call]` returned, into
/// a struct off the stack, as `(step, base, offset)`.
fn stored_result(
   ix: &Index<'_>,
   steps: &[Step],
   regs: &[Regs],
   call: usize,
) -> Option<(usize, Reg, isize)> {
   let mut found = None;
   let mut index = call;
   flow::follow(ix.isa, &steps[call + 1..], ix.isa.ret(), |step, holds| {
      index += 1;
      if found.is_some() {
         return;
      }
      let offset = match step.op {
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } if holds(value) => Some((base, offset)),
         Op::StorePair {
            values,
            base,
            offset,
            size: 8,
         } => {
            let at = values.iter().position(|&value| holds(value));
            at.map(|at| (base, offset + 8 * isize::from(at == 1)))
         },
         _ => None,
      };
      if let Some((base, offset)) = offset
         && off_stack(ix, &regs[index], base)
      {
         found = Some((index, base, offset));
      }
   });
   found
}

/// The `Rc<dyn Fn>` a handler setter stores, and the size of what it returns.
///
/// It stores the boxed closure into its copy of `self` with the closure's
/// vtable in the next word, and copies that copy out to its return slot.
pub(crate) fn handler_store(ix: &Index<'_>, setter: usize) -> Option<(usize, usize)> {
   const VTABLE: usize = 6;
   const COPY: usize = 12;
   let steps = ix.func(setter).ok()?.flat_steps();
   let regs = regs_of(ix, &steps);
   // arm64 stores both words at once, `stp xData, xVtable, [self, #field]`.
   let pair = || {
      steps.iter().enumerate().find_map(|(at, step)| {
         let Op::StorePair {
            values: [_, vtable],
            base,
            offset: field,
            size: 8,
         } = step.op
         else {
            return None;
         };
         (off_stack(ix, &regs[at], base) && matches!(regs[at][usize::from(vtable)], Val::Addr(_)))
            .then_some((field, at))
      })
   };
   let (field, vtable) = steps.iter().enumerate().find_map(|(at, step)| {
      let Op::Store {
         value: Value::Reg(_),
         base,
         offset: field,
         size: 8,
      } = step.op
      else {
         return None;
      };
      if !off_stack(ix, &regs[at], base) {
         return None;
      }
      let vtable = (at + 1..steps.len().min(at + VTABLE)).find(|&next| {
         matches!(steps[next].op, Op::Store {
            value: Value::Reg(value),
            base: vtable_base,
            offset,
            size: 8,
         } if vtable_base == base
            && offset == field + 8
            && matches!(regs[next][usize::from(value)], Val::Addr(_)))
      })?;
      Some((field, vtable))
   })
   .or_else(pair)?;
   let size = copies(ix, &steps, &regs)
      .into_iter()
      .find(|copy| (vtable + 1..vtable + COPY).contains(&copy.step))
      .map(|copy| copy.len)
      .or_else(|| copied_out(ix, &steps, steps[vtable].at))?;
   Some((usize::try_from(field).ok()?, size))
}

/// How far `steps` past `after` write into the return slot, for a setter that
/// copies `self` out with inline loads and stores (macOS arm64 2.0.101557).
fn copied_out(ix: &Index<'_>, steps: &[Step], after: usize) -> Option<usize> {
   let mut end = None;
   flow::follow(ix.isa, steps, ix.isa.sret(), |step, holds| {
      let (base, offset, size) = match step.op {
         Op::Store {
            base, offset, size, ..
         }
         | Op::VecStore {
            base, offset, size, ..
         } => (base, offset, isize::from(size)),
         Op::StorePair {
            base, offset, size, ..
         }
         | Op::VecStorePair {
            base, offset, size, ..
         } => (base, offset, 2 * isize::from(size)),
         _ => return,
      };
      if step.at > after && holds(base) {
         end = end.max(usize::try_from(offset + size).ok());
      }
   });
   end
}

/// The field `style_mut` loads from the `Interactivity` it reads at
/// `self + interactivity`.
fn base_style(ix: &Index<'_>, style_mut: usize, interactivity: usize) -> Option<usize> {
   let this = ix.isa.arg(0)?;
   let interactivity = isize::try_from(interactivity).ok()?;
   let steps = ix.func(style_mut).ok()?.flat_steps();
   steps.iter().enumerate().find_map(|(at, step)| {
      let Op::Load { reg, base, offset, size: 8 } = step.op else {
         return None;
      };
      if base != this || offset != interactivity {
         return None;
      }
      steps[at + 1..].iter().find_map(|next| {
         match next.op {
            Op::Load { base, offset, size: 8, .. } if base == reg => usize::try_from(offset).ok(),
            _ => None,
         }
      })
   })
}

/// Where a `Switch` setter keeps its `Option<SharedString>`: it reads the tag
/// byte (`movzx eax, byte [self + off]`, `ldrb w8, [x23, #off]!`) and checks it
/// for `None` (`cmp al, 0xff`). Some monomorphizations wrap the setter of the
/// `Switch`'s leading field struct, which keeps the same offsets, so a setter
/// without the load is read through its calls.
fn option_string_field(ix: &Index<'_>, setter: usize) -> Option<usize> {
   let tag_load = |func: &Func<'_>| {
      let steps = func.flat_steps();
      let regs = regs_of(ix, &steps);
      steps.iter().enumerate().find_map(|(at, step)| {
         let (reg, base, offset) = match (step.op, step.native) {
            (
               Op::Load {
                  reg,
                  base,
                  offset,
                  size: 1,
               },
               _,
            ) => (reg, base, offset),
            (
               _,
               Native::Arm64(Insn::Writeback {
                  rt,
                  rn,
                  imm,
                  load: true,
               }),
            ) => (rt, rn, imm),
            _ => return None,
         };
         // Windows arm64 schedules up to three unrelated loads before the test.
         let none = steps[at + 1..]
            .iter()
            .take(5)
            .take_while(|next| {
               next.op == (Op::Cmp { reg, value: 0xFF }) || next.writes & (1 << reg) == 0
            })
            .any(|next| next.op == (Op::Cmp { reg, value: 0xFF }));
         (none && off_stack(ix, &regs[at], base) && offset > 0)
            .then(|| usize::try_from(offset).ok())?
      })
   };
   let func = ix.func(setter).ok()?;
   tag_load(&func)
      .or_else(|| copied_string_field(ix, &func))
      .or_else(|| {
         func
            .calls()
            .into_iter()
            .find_map(|callee| tag_load(&ix.func(callee).ok()?))
      })
}

/// Where a setter `(out, self, &value)` copies the 24-byte value into `self`,
/// read off the copy of its last word. 2.0.101557 drops the old description
/// through an outlined call that takes the field's address, so no tag load is
/// left to read. Windows arm64 spills both arguments to the frame, so a reload
/// of a spilled argument counts as the argument.
fn copied_string_field(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   const VALUE: isize = 0x10_0000;
   const LAST: isize = 0x10;
   // arm64 returns through x8, so `self` is the first argument there.
   let first = usize::from(ix.isa != Isa::Aarch64);
   let this = ix.isa.arg(first)?;
   let value = ix.isa.arg(first + 1)?;
   let mut steps = seeded_steps(ix, func.flat_steps(), &[(this, 0), (value, VALUE)]);
   let spilled = regs_of(ix, &steps);
   let sp = ix.isa.sp();
   let mut slots = HashMap::<isize, isize>::new();
   for (at, step) in steps.iter_mut().enumerate() {
      let frame = |base: Reg| match spilled[at][usize::from(base)] {
         Val::Stack(slot) if slot < ARG / 2 => Some(slot),
         _ => None,
      };
      match step.op {
         Op::Store { value: Value::Reg(reg), base, offset, size: 8 } => {
            if let (Some(slot), Val::Stack(seed)) = (frame(base), spilled[at][usize::from(reg)])
               && seed >= ARG / 2
            {
               slots.insert(slot + offset, seed);
            }
         },
         Op::Load { reg, base, offset, size: 8 } => {
            if let (Some(slot), Val::Stack(now)) = (frame(base), spilled[at][usize::from(sp)])
               && let Some(&seed) = slots.get(&(slot + offset))
            {
               step.op = Op::Offset { reg, base: sp, offset: seed - now };
            }
         },
         _ => {},
      }
   }
   let regs = regs_of(ix, &steps);
   let at_seed = |at: usize, base: Reg, offset: isize| match regs[at][usize::from(base)] {
      Val::Stack(seed) if seed >= ARG / 2 => Some(seed - ARG + offset),
      _ => None,
   };
   steps.iter().enumerate().find_map(|(at, step)| {
      let Op::Load { reg, base, offset, size: 8 } = step.op else {
         return None;
      };
      if at_seed(at, base, offset) != Some(VALUE + LAST) {
         return None;
      }
      steps[at + 1..].iter().enumerate().take(4).find_map(|(skip, next)| {
         let Op::Store { value: Value::Reg(stored), base, offset, size: 8 } = next.op else {
            return None;
         };
         let field = at_seed(at + 1 + skip, base, offset)? - LAST;
         (stored == reg && (1..VALUE).contains(&field)).then(|| usize::try_from(field).ok())?
      })
   })
}

/// How often each byte of a `size`-byte struct is set to a constant right
/// after `ctor` returns it, over every call site, as `(count, offset)` with
/// the most set first.
///
/// The caller passes a stack slot as the return slot and stores through it,
/// or through a register pointing into it, before its next call or branch.
fn post_ctor_byte_stores(ix: &Index<'_>, ctor: usize, size: usize) -> Vec<(usize, usize)> {
   const AFTER: usize = 16;
   let Some(slot) = ix.isa.slot() else {
      return Vec::new();
   };
   let Ok(ctor_fn) = ix.func(ctor) else {
      return Vec::new();
   };
   let mut counts = HashMap::<usize, usize>::new();
   for caller in ctor_fn.flat_callers() {
      let steps = caller.flat_steps();
      let regs = regs_of(ix, &steps);
      for (at, step) in steps.iter().enumerate() {
         if step.op != Op::Call(ctor) {
            continue;
         }
         let Val::Stack(base) = regs[at][usize::from(slot)] else {
            continue;
         };
         let mut held = regs[at];
         held[usize::from(ix.isa.ret())] = Val::Stack(base);
         let mut seen = HashSet::new();
         for next in steps[at + 1..].iter().take(AFTER) {
            if flow::calls(next) || matches!(next.op, Op::Jump(_) | Op::Branch(_) | Op::Ret) {
               break;
            }
            if let Op::Store {
               value,
               base: store_base,
               offset,
               size: 1,
            } = next.op
               && let Val::Stack(from) = held[usize::from(store_base)]
               && match value {
                  Value::Imm(_) => true,
                  Value::Reg(reg) => {
                     Some(reg) == ix.isa.zero() || matches!(held[usize::from(reg)], Val::Imm(_))
                  },
               }
               && let Ok(field) = usize::try_from(from + offset - base)
               && field < size
               && seen.insert(field)
            {
               *counts.entry(field).or_default() += 1;
            }
            let before = held;
            for (reg, val) in held.iter_mut().enumerate() {
               if next.writes & 1 << reg != 0 {
                  *val = Val::Unknown;
               }
            }
            match next.op {
               Op::Imm { reg, value } => held[usize::from(reg)] = Val::Imm(value),
               Op::Move { dst, src } => held[usize::from(dst)] = before[usize::from(src)],
               Op::Offset { reg, base, offset } => {
                  held[usize::from(reg)] = match before[usize::from(base)] {
                     Val::Stack(from) => Val::Stack(from + offset),
                     _ => Val::Unknown,
                  };
               },
               _ => {},
            }
         }
      }
   }
   let mut ranked = counts
      .into_iter()
      .map(|(field, count)| (count, field))
      .collect::<Vec<_>>();
   ranked.sort_unstable_by(|a, b| b.cmp(a));
   ranked
}

/// The bytes a constructor writes through its return slot, as `(offset,
/// len)`: its stores, a `memcpy` into the slot, and what the functions it
/// calls with a pointer into the slot write, `depth` calls down. arm64
/// constructors call shared tails that keep writing through the caller's
/// registers, so each callee starts with every register the caller pointed
/// into the slot.
fn slot_stores(ix: &Index<'_>, ctor: usize, depth: usize) -> Vec<(usize, usize)> {
   let Some(slot) = ix.isa.slot() else {
      return Vec::new();
   };
   let mut stores = Vec::new();
   seeded_stores(ix, ctor, &[(slot, 0)], depth, &mut stores);
   stores
      .into_iter()
      .filter_map(|(at, len)| Some((usize::try_from(at).ok()?, len)))
      .collect()
}

fn seeded_stores(
   ix: &Index<'_>,
   func: usize,
   seeds: &[(Reg, isize)],
   depth: usize,
   stores: &mut Vec<(isize, usize)>,
) {
   let (Some(dest), Some(len)) = (ix.isa.arg(0), ix.isa.arg(2)) else {
      return;
   };
   let Ok(func) = ix.func(func) else {
      return;
   };
   let sp = ix.isa.sp();
   let steps = seeded_steps(ix, func.flat_steps(), seeds);
   let regs = regs_of(ix, &steps);
   for (at, step) in steps.iter().enumerate() {
      let into = |base: Reg| arg_offset(regs[at][usize::from(base)]);
      if flow::calls(step) {
         if let (Some(to), Val::Imm(bytes)) = (into(dest), regs[at][usize::from(len)]) {
            stores.extend(usize::try_from(bytes).ok().map(|bytes| (to, bytes)));
            continue;
         }
         let Op::Call(callee) = step.op else {
            continue;
         };
         let inner = (0..32)
            .filter(|&reg| reg != sp)
            .filter_map(|reg| Some((reg, into(reg)?)))
            .collect::<Vec<_>>();
         if depth > 0 && !inner.is_empty() {
            seeded_stores(ix, callee, &inner, depth - 1, stores);
         }
         continue;
      }
      let (base, offset, size, count) = match step.op {
         Op::Store {
            base, offset, size, ..
         } => (base, offset, size, 1),
         Op::StorePair {
            base, offset, size, ..
         } => (base, offset, size, 2),
         _ => {
            let Some((base, offset, size)) = clears(ix, step) else {
               continue;
            };
            (base, offset, size, 1)
         },
      };
      let Some(to) = into(base) else {
         continue;
      };
      for word in 0..count {
         stores.push((to + offset + isize::from(size) * word, usize::from(size)));
      }
   }
}

/// Whether `ctor` still sets each of `fields` and fills no more than `size`
/// bytes.
fn check(ix: &Index<'_>, name: &str, ctor: usize, size: usize, fields: &[usize]) -> Found<()> {
   let stores = slot_stores(ix, ctor, 2);
   let extent = stores.iter().map(|&(at, len)| at + len).max().unwrap_or(0);
   if extent == 0 || extent > size {
      return Err(format!("{name} fills {extent:#x} bytes of {size:#x}"));
   }
   if let Some(field) = fields
      .iter()
      .find(|&&field| !stores.iter().any(|&(at, _)| at == field))
   {
      return Err(format!("{name} no longer sets +{field:#x}"));
   }
   Ok(())
}

fn fits(name: &str, size: usize, cap: usize) -> Found<usize> {
   if size == 0 || size > cap {
      return Err(format!(
         "{name} is {size:#x} bytes, the runtime reserves {cap:#x}"
      ));
   }
   Ok(size)
}

/// Win64 passes the fifth argument in the stack slot above the four register
/// homes.
const WIN64_ARG4: isize = 0x20;

/// Field name to offset in a derived `Debug::fmt`, with nested structs as
/// `outer.inner`, following each field's `&dyn Debug` vtable `depth` deep.
///
/// Each field is a call `field(builder, name, len, &self.field, vtable)`: the
/// name and vtable are addresses, the length a constant, and the field `self`
/// plus its offset. The `field` call is the one most such calls go to.
fn debug_fields(ix: &Index<'_>, func: &Func<'_>, depth: usize) -> HashMap<String, usize> {
   let mut out = HashMap::new();
   let Some(this) = ix.isa.arg(0) else {
      return out;
   };
   let steps = seeded_steps(ix, func.steps(), &[(this, 0)]);
   let regs = regs_of(ix, &steps);
   let arg = |at: usize, index: usize| -> Val {
      if let Some(reg) = ix.isa.arg(index) {
         return regs[at][usize::from(reg)];
      }
      let sp = ix.isa.sp();
      steps[..at]
         .iter()
         .enumerate()
         .rev()
         .take_while(|(_, step)| !flow::calls(step))
         .find_map(|(store, step)| {
            match step.op {
               Op::Store {
                  value: Value::Reg(reg),
                  base,
                  offset: WIN64_ARG4,
                  size: 8,
               } if base == sp => Some(regs[store][usize::from(reg)]),
               _ => None,
            }
         })
         .unwrap_or_default()
   };
   let calls = steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         let Op::Call(target) = step.op else {
            return None;
         };
         let (Val::Addr(name), Val::Imm(len)) = (arg(at, 1), arg(at, 2)) else {
            return None;
         };
         let len = usize::try_from(len)
            .ok()
            .filter(|len| (1..64).contains(len))?;
         let offset = usize::try_from(arg_offset(arg(at, 3))?).ok()?;
         let vtable = match arg(at, 4) {
            Val::Addr(vtable) => Some(vtable),
            _ => None,
         };
         Some((target, name, len, offset, vtable))
      })
      .collect::<Vec<_>>();
   let mut targets = HashMap::<usize, usize>::new();
   for &(target, ..) in &calls {
      *targets.entry(target).or_default() += 1;
   }
   let Some(field_fn) = targets
      .into_iter()
      .max_by_key(|&(target, count)| (count, std::cmp::Reverse(target)))
      .map(|(target, _)| target)
   else {
      return out;
   };
   for (target, name, len, offset, vtable) in calls {
      let text = ix
         .image
         .read(name, len)
         .and_then(|text| std::str::from_utf8(text).ok());
      let Some(text) = text.filter(|text| target == field_fn && !out.contains_key(*text)) else {
         continue;
      };
      out.insert(text.to_owned(), offset);
      let fmt = vtable
         .and_then(|vtable| ix.image.read_usize(vtable + 0x18))
         .and_then(|fmt| ix.func(fmt).ok());
      if depth > 0
         && let Some(fmt) = fmt
      {
         for (inner, at) in debug_fields(ix, &fmt, depth - 1) {
            out.entry(format!("{text}.{inner}")).or_insert(offset + at);
         }
      }
   }
   out
}

/// `StyleRefinement`'s field offsets by name, from `<StyleRefinement as
/// Debug>::fmt`, the one loader of the bare type name that prints `text`,
/// `padding` and `gap`.
pub(crate) fn style_fields(ix: &Index<'_>) -> Found<HashMap<String, usize>> {
   let names = ix
      .text(b"StyleRefinement")
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .map(|func| func.start)
      .collect::<HashSet<_>>();
   let mut found = names
      .into_iter()
      .filter_map(|start| ix.func(start).ok())
      .map(|func| debug_fields(ix, &func, 1))
      .filter(|fields| {
         ["text", "padding", "gap", "padding.top", "gap.width"]
            .iter()
            .all(|field| fields.contains_key(*field))
      })
      .collect::<Vec<_>>();
   if found.len() != 1 {
      return Err(format!(
         "StyleRefinement Debug matched {} functions",
         found.len()
      ));
   }
   Ok(found.remove(0))
}

/// [`StyleOffsets`] from [`style_fields`], with the text lines it decodes.
fn style_offsets(ix: &Index<'_>, bytes: usize) -> Found<StyleOffsets> {
   let fields = style_fields(ix)?;
   let mut style = style_from_fields(&fields, bytes)?;
   style.underline = text_line(ix, &fields, "underline", "UnderlineStyle", true);
   style.strikethrough = text_line(ix, &fields, "strikethrough", "StrikethroughStyle", false);
   if let Some(end) = [style.underline, style.strikethrough]
      .into_iter()
      .flatten()
      .map(|line| line.end())
      .max()
      && end > bytes
   {
      return Err(format!(
         "StyleRefinement is {bytes:#x} bytes, its text lines reach {end:#x}"
      ));
   }
   Ok(style)
}

/// Where `text.<field>` sits and, from `<&name as Debug>::fmt` (the one
/// loader of the bare type name), where its fields sit in it.
///
/// That `fmt` hands the formatter `&self.field` for each field, through a
/// calling convention of the compiler's own, so the fields are told apart by
/// layout instead of by name: rustc puts the `bool` after the 4-aligned
/// fields, and the 20-byte `Option<Hsla>` is the field with that much room
/// before the next. `None` when anything is missing or doubtful.
fn text_line(
   ix: &Index<'_>,
   fields: &HashMap<String, usize>,
   field: &str,
   name: &str,
   wavy: bool,
) -> Option<TextLine> {
   const COLOR: usize = 20;
   let at = *fields.get(&format!("text.{field}"))?;
   let funcs = ix
      .text(name.as_bytes())
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .map(|func| func.start)
      .collect::<HashSet<_>>();
   let [func] = funcs.into_iter().collect::<Vec<_>>()[..] else {
      return None;
   };
   let mut offsets = pointee_offsets(ix, func)?;
   offsets.sort_unstable();
   let wavy = if wavy { Some(offsets.pop()?) } else { None };
   let [first, second] = offsets[..] else {
      return None;
   };
   let (color, thickness) = if second - first >= COLOR {
      (first, second)
   } else if wavy.is_none_or(|wavy| wavy - second >= COLOR) {
      (second, first)
   } else {
      return None;
   };
   let aligned = color % 4 == 0 && thickness % 4 == 0;
   let apart = thickness + 4 <= color || color + COLOR <= thickness;
   (aligned && apart).then_some(TextLine {
      at,
      thickness,
      color,
      wavy,
   })
}

/// The distinct offsets into `**arg0` that `func` forms, for a `fmt` taking
/// `&&T`, or `None` for fewer than two or more than three.
fn pointee_offsets(ix: &Index<'_>, func: usize) -> Option<Vec<usize>> {
   let this = ix.isa.arg(0)?;
   let steps = seeded_steps(ix, ix.func(func).ok()?.steps(), &[(this, 0)]);
   let offsets = regs_of(ix, &steps)
      .iter()
      .flatten()
      .filter_map(|value| {
         match *value {
            Val::Spilled {
               slot: ARG,
               bias,
            } => usize::try_from(bias).ok(),
            _ => None,
         }
      })
      .collect::<HashSet<_>>();
   (2..=3)
      .contains(&offsets.len())
      .then(|| offsets.into_iter().collect())
}

pub(crate) const EDGES: [&str; 4] = ["top", "right", "bottom", "left"];
pub(crate) const AXES: [&str; 2] = ["width", "height"];

/// Field `name`'s parts, `name.top` and so on, each where `get` finds it.
pub(crate) fn sides<const N: usize>(
   name: &str,
   parts: [&str; N],
   get: impl Fn(&str) -> Found<usize>,
) -> Found<[usize; N]> {
   let mut found = [0; N];
   for (at, part) in found.iter_mut().zip(parts) {
      *at = get(&format!("{name}.{part}"))?;
   }
   Ok(found)
}

/// [`StyleOffsets`] from `StyleRefinement`'s fields by name, checked against
/// its size.
fn style_from_fields(fields: &HashMap<String, usize>, bytes: usize) -> Found<StyleOffsets> {
   let get = |name: &str| -> Found<usize> {
      fields
         .get(name)
         .copied()
         .ok_or_else(|| format!("StyleRefinement Debug has no {name}"))
   };
   let edges = |name| sides(name, EDGES, get);
   let axes = |name| sides(name, AXES, get);
   let style = StyleOffsets {
      bytes,
      font_size: get("text.font_size")?,
      line_height: get("text.line_height")?,
      font_family: get("text.font_family")?,
      font_weight: fields.get("text.font_weight").copied(),
      text_color: get("text.color")?,
      white_space: get("text.white_space")?,
      font_style: fields.get("text.font_style").copied(),
      underline: None,
      strikethrough: None,
      flex_shrink: get("flex_shrink")?,
      flex_grow: fields.get("flex_grow").copied(),
      opacity: get("opacity")?,
      background: get("background")?,
      border_color: get("border_color")?,
      overflow_x: get("overflow.x")?,
      restrict_scroll: fields.get("restrict_scroll_to_axis").copied(),
      overflow_y: get("overflow.y")?,
      position: get("position")?,
      flex_wrap: get("flex_wrap")?,
      display: get("display")?,
      flex_direction: get("flex_direction")?,
      align_items: get("align_items")?,
      align_self: get("align_self")?,
      justify_content: get("justify_content")?,
      mouse_cursor: get("mouse_cursor")?,
      border_widths: edges("border_widths")?,
      corner_radii: [
         get("corner_radii.top_left")?,
         get("corner_radii.top_right")?,
         get("corner_radii.bottom_right")?,
         get("corner_radii.bottom_left")?,
      ],
      padding: edges("padding")?,
      margin: edges("margin")?,
      inset: edges("inset")?,
      gap: axes("gap")?,
      size: axes("size")?,
      min_size: axes("min_size")?,
      max_size: axes("max_size")?,
   };
   // The widest value the runtime writes into each field: `Option<Hsla>` is
   // 20 bytes, `Option<Background>` 0x48, a `SharedString` 24, a length 8.
   let single = [
      (style.font_size, 8),
      (style.line_height, 8),
      (style.font_family, 24),
      (style.font_weight.unwrap_or_default(), 8),
      (style.text_color, 20),
      (style.white_space, 1),
      (style.font_style.unwrap_or_default(), 1),
      (style.flex_shrink, 8),
      (style.flex_grow.unwrap_or_default(), 8),
      (style.opacity, 8),
      (style.background, 0x48),
      (style.border_color, 20),
      (style.overflow_x, 1),
      (style.restrict_scroll.unwrap_or_default(), 1),
      (style.overflow_y, 1),
      (style.position, 1),
      (style.flex_wrap, 1),
      (style.display, 1),
      (style.flex_direction, 1),
      (style.align_items, 1),
      (style.align_self, 1),
      (style.justify_content, 1),
      (style.mouse_cursor, 1),
   ];
   let lengths = [
      &style.border_widths[..],
      &style.corner_radii,
      &style.padding,
      &style.inset,
      &style.gap,
      &style.size,
      &style.min_size,
      &style.max_size,
   ]
   .into_iter()
   .flatten()
   .map(|&at| (at, 8));
   if let Some(end) = single
      .into_iter()
      .chain(lengths)
      .map(|(at, len)| at.saturating_add(len))
      .max()
      && end > bytes
   {
      return Err(format!(
         "StyleRefinement is {bytes:#x} bytes, its fields reach {end:#x}"
      ));
   }
   Ok(style)
}

/// [`DivLayout`] from `div_child_div` and `Div::new`.
///
/// `div_child_div` pushes the child at `self + children` (`lea arg0, [div +
/// children]; ..; call push`), then moves the `Div` out: a `memcpy` of its size
/// on x86, a copy field by field through the return slot on arm64.
/// `Div::new` boxes `Interactivity` (`alloc(size, 8)`) and stores the box in
/// the `Div`.
fn div_layout(ix: &Index<'_>, gpui: &Gpui) -> Found<DivLayout> {
   let first = ix.isa.arg(0).ok_or("ISA has no arg0 register")?;
   let child = ix.func(gpui.div_child_div)?.flat_steps();
   let regs = regs_of(ix, &child);
   let children = child
      .iter()
      .enumerate()
      .find_map(|(at, step)| {
         let Op::Offset { reg, base, offset } = step.op else {
            return None;
         };
         let pushes = child[at + 1..].iter().take(3).any(flow::calls);
         (reg == first && off_stack(ix, &regs[at], base) && offset > 0 && pushes)
            .then(|| usize::try_from(offset).ok())?
      })
      .ok_or("Div children SmallVec offset not found")?;
   let copied = slot_stores(ix, gpui.div_child_div, 0)
      .into_iter()
      .map(|(at, len)| at + len)
      .max();
   let div_size = fits("Div", copied.ok_or("Div size not found")?, layout::DIV_CAP)?;

   let new = ix.func(gpui.div_new)?.flat_steps();
   let regs = regs_of(ix, &new);
   let (alloc, interactivity_size) = const_calls(ix, &new, &regs)
      .into_iter()
      .find_map(|(at, size, align)| {
         (align == 8 && (0x100..0x2000).contains(&size))
            .then(|| Some((at, usize::try_from(size).ok()?)))
            .flatten()
      })
      .ok_or("Div::new Interactivity allocation not found")?;
   let (_, _, interactivity) =
      stored_result(ix, &new, &regs, alloc).ok_or("Div::new Interactivity store not found")?;
   let interactivity = usize::try_from(interactivity).map_err(|err| err.to_string())?;
   if children + 0x48 > div_size || interactivity + 8 > div_size {
      return Err("Div children or Interactivity sit past the Div".to_owned());
   }
   check(ix, "Div::new", gpui.div_new, div_size, &[interactivity])?;
   let base_style = base_style(ix, gpui.div_style_mut, interactivity)
      .ok_or("Div::style_mut no longer reads the base style box")?;
   if base_style + 8 > interactivity_size {
      return Err("the base style box sits past the Interactivity".to_owned());
   }
   Ok(DivLayout {
      size: div_size,
      children,
      interactivity,
      interactivity_size,
      base_style,
   })
}

/// `Interactivity::default`, a callee of `Div::new`, boxes the
/// `StyleRefinement` with `alloc(size, 8)` in its first steps.
fn style_bytes(ix: &Index<'_>, div_new: usize) -> Found<usize> {
   const HEAD: usize = 40;
   let mut callees = ix.func(div_new)?.calls();
   callees.dedup();
   callees
      .into_iter()
      .filter_map(|callee| ix.func(callee).ok())
      .find_map(|callee| {
         let mut head = callee.flat_steps();
         head.truncate(HEAD);
         let regs = regs_of(ix, &head);
         const_calls(ix, &head, &regs)
            .into_iter()
            .find_map(|(_, size, align)| {
               (align == 8 && (0x200..=0x400).contains(&size))
                  .then(|| usize::try_from(size).ok())
                  .flatten()
            })
      })
      .ok_or_else(|| "Interactivity::default StyleRefinement allocation not found".to_owned())
}

/// Decodes the [`GpuiLayout`] from the builders.
///
/// Each constructor must still set the fields the runtime overwrites and fit
/// its buffer. A layout that does not decode turns the settings page and
/// accessories off.
pub fn gpui_layouts(ix: &Index<'_>, gpui: &Gpui) -> Found<GpuiLayout> {
   let div = div_layout(ix, gpui)?;

   let (on_change, switch_size) =
      handler_store(ix, gpui.switch_on_change).ok_or("Switch::on_change Rc store not found")?;
   let switch_size = fits("Switch", switch_size, layout::SCRATCH_CAP)?;
   let label = option_string_field(ix, gpui.switch_label).ok_or("Switch::label not found")?;
   let description =
      option_string_field(ix, gpui.switch_desc).ok_or("Switch::description not found")?;
   if label.max(description) + 24 > switch_size || on_change + 16 > switch_size {
      return Err("Switch fields sit past the Switch".to_owned());
   }
   check(ix, "Switch::new", gpui.switch_new, switch_size, &[
      on_change,
   ])?;
   let switch = SwitchLayout {
      size: switch_size,
      label,
      description,
      on_change,
   };

   let (on_click, button_size) =
      handler_store(ix, gpui.button_on_click).ok_or("Button::on_click Rc store not found")?;
   let button_size = fits("Button", button_size, layout::SCRATCH_CAP)?;
   if on_click + 16 > button_size {
      return Err("Button on_click sits past the Button".to_owned());
   }
   // The variant is the byte set most often after `Button::new`, the size the
   // next (877 and 153 stores, then 33, on the 2026-11 Windows build).
   let (variant, scale) = match post_ctor_byte_stores(ix, gpui.button_new, button_size)[..] {
      [(top, variant), (second, scale), ref rest @ ..]
         if top >= 3 * second && rest.first().is_none_or(|&(third, _)| second >= 3 * third) =>
      {
         (variant, scale)
      },
      _ => (layout::SCRATCH_CAP, layout::SCRATCH_CAP),
   };
   let set = [on_click, variant, scale]
      .into_iter()
      .filter(|&field| field < button_size)
      .collect::<Vec<_>>();
   check(ix, "Button::new", gpui.button_new, button_size, &set)?;
   let button = ButtonLayout {
      size: button_size,
      on_click,
      variant,
      scale,
   };

   let style = style_offsets(ix, style_bytes(ix, gpui.div_new)?)?;
   Ok(GpuiLayout {
      style,
      div,
      switch,
      button,
   })
}
