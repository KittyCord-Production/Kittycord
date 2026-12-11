//! Mana's `Clickable`, the hoverable wrapper Discord's toolbar buttons are,
//! with the tooltip it draws from its label.

use std::collections::{
   BTreeMap,
   HashMap,
};

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Op,
      Reg,
      Step,
      Value,
      flow,
   },
   locate::{
      channel,
      gpui,
      gpui_layout,
   },
};

/// `(destination, length)` registers of a block copy: `rep movsb` on x86-64,
/// `memcpy(x0, x1, x2)` on arm64.
fn copy_regs(isa: Isa) -> Option<(Reg, Reg)> {
   const RDI: Reg = 7;
   const RCX: Reg = 1;
   match isa {
      Isa::X86_64 { .. } => Some((RDI, RCX)),
      _ => Some((isa.arg(0)?, isa.arg(2)?)),
   }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Clickable {
   /// `new(out, id, id_len, label: &mut SharedString) -> out`, whose label
   /// the tooltip shows.
   pub new:        usize,
   /// `into_any(out: &mut AnyElement, clickable) -> out`.
   pub into_any:   usize,
   pub size:       usize,
   /// Where the `Div` the content goes in sits, and the bytes `new` copies
   /// there.
   pub inner:      usize,
   pub inner_size: usize,
   /// The tooltip placement byte: none while `0xFF`, 0 above, 1 below.
   pub tooltip:    usize,
}

const TYPE_NAME: &[u8] = b"mana_gpui::components::clickable::Clickable";

/// The channel toolbar's button builder makes a `Clickable` and sets its
/// tooltip placement with struct update syntax right after:
///
/// ```text
/// call Clickable::new; ..; mov ecx, tooltip; rep movsb; mov [rdx + tooltip], cl
/// ```
///
/// where the copy before the field is as long as the field's offset.
/// `Clickable::new` copies the inner `Div` it built into place the same way
/// (`lea rdi, [out + inner]; mov ecx, size; rep movsb`), and `into_any` is the
/// busiest function naming the type.
pub fn clickable(ix: &Index<'_>) -> Found<Clickable> {
   let into_any = ix
      .literal(TYPE_NAME)
      .iter()
      .max_by_key(|func| func.callers().iter().count())
      .map(|func| func.start)
      .ok_or("Clickable is never named in code")?;
   let (new, size, tooltip) = toolbar_placement(ix).or_else(|err| {
      element_placement(ix, &ix.func(into_any)?).map_err(|later| format!("{err}, and {later}"))
   })?;
   let (inner, inner_size) = inner_copy(ix, &ix.func(new)?)
      .ok_or_else(|| format!("Clickable::new {new:#x} copies no inner Div"))?;
   Ok(Clickable {
      new,
      into_any,
      size,
      inner,
      inner_size,
      tooltip,
   })
}

/// `(new, size, tooltip)` from the channel toolbar's button builder.
fn toolbar_placement(ix: &Index<'_>) -> Found<(usize, usize, usize)> {
   let toolbar = channel::channel_toolbar(ix)?;
   let builder = ix.func(toolbar.button)?;
   let mut works = vec![builder];
   works.extend(
      builder
         .calls()
         .into_iter()
         .filter_map(|callee| ix.function(callee)),
   );
   let found = works
      .iter()
      .filter_map(|func| placement(ix.isa, func).map(|(new, field, _)| (new, field)))
      .collect::<Vec<_>>();
   let (new, tooltip) = match found.as_slice() {
      [found] => *found,
      found => return Err(format!("toolbar button tooltip placements: {found:x?}")),
   };
   if tooltip >= toolbar.button_size {
      return Err(format!(
         "the tooltip placement +{tooltip:#x} sits past the {:#x}-byte Clickable",
         toolbar.button_size
      ));
   }
   Ok((new, toolbar.button_size, tooltip))
}

/// `(new, size, tooltip)` for builds whose toolbar buttons are no longer
/// `Clickable`s: `new` is the function building an inner `Div` that the most
/// callers of `into_any` call, the placement is the byte `new` leaves `0xFF`
/// that its callers set, and the size is what `into_any` moves the value in.
fn element_placement(ix: &Index<'_>, into_any: &Func<'_>) -> Found<(usize, usize, usize)> {
   let div = gpui_layout::gpui_layouts(ix, &gpui::gpui(ix)?)?.div.size;
   let mut built = BTreeMap::<usize, usize>::new();
   for caller in into_any.callers() {
      let mut calls = caller.calls();
      calls.sort_unstable();
      calls.dedup();
      for callee in calls {
         *built.entry(callee).or_default() += 1;
      }
   }
   let new = built
      .into_iter()
      .filter_map(|(callee, count)| Some((ix.function(callee)?, count)))
      // A plain `Div` builder copies one too, but sets no byte past it.
      .filter(|(func, _)| {
         inner_copy(ix, func).is_some_and(|(inner, size)| {
            size == div
               && unset_bytes(ix.isa, func)
                  .iter()
                  .any(|&byte| byte >= inner + size)
         })
      })
      .max_by_key(|&(_, count)| count)
      .map(|(func, _)| func)
      .ok_or("no caller of Clickable::into_any builds one")?;
   let unset = unset_bytes(ix.isa, &new);
   // Each placement, and whether a caller stores a constant there.
   let mut placements = BTreeMap::<usize, bool>::new();
   // arm64 builds reach `new` through outlined stubs that end in a jump to it.
   let stubs = new
      .callers()
      .iter()
      .filter(|caller| {
         ix.outlined(caller.start, 12)
            .is_some_and(|steps| steps.last().map(|step| step.op) == Some(Op::Jump(new.start)))
      })
      .map(|stub| stub.start)
      .collect::<Vec<_>>();
   for caller in new.flat_callers().iter() {
      if let Some((_, tooltip, value)) =
         placement(ix.isa, caller).filter(|&(called, tooltip, _)| {
            (called == new.start || stubs.contains(&called)) && unset.contains(&tooltip)
         })
      {
         *placements.entry(tooltip).or_default() |= matches!(value, Value::Imm(_));
      }
   }
   // arm64 callers also set the byte before the placement this way, from a
   // flag they computed. Only the placement is ever set to a constant side.
   let constant = placements
      .iter()
      .filter_map(|(&tooltip, &constant)| constant.then_some(tooltip))
      .collect::<Vec<_>>();
   let tooltip = match (
      placements.keys().collect::<Vec<_>>().as_slice(),
      constant.as_slice(),
   ) {
      ([tooltip], _) => **tooltip,
      (_, [tooltip]) => *tooltip,
      _ => {
         return Err(format!(
            "Clickable::new {:#x} callers' tooltip placements: {placements:x?}",
            new.start
         ));
      },
   };
   let new = new.start;
   let length = ix.isa.arg(2).ok_or("no third argument register")?;
   let copied = |steps: &[Step]| {
      steps.iter().enumerate().find_map(|(at, step)| {
         let Op::Imm { reg, value } = step.op else {
            return None;
         };
         let call = steps[at + 1..].iter().take(3).position(flow::calls)?;
         (reg == length
            && !steps[at + 1..=at + call]
               .iter()
               .any(|step| matches!(step.op, Op::Imm { reg, .. } if reg == length)))
         .then(|| usize::try_from(value).ok())?
      })
   };
   // Flattening turns an ELF `memcpy` PLT stub's `br` into plain steps, so
   // its call is only seen unflattened.
   let size = copied(&into_any.flat_steps())
      .or_else(|| copied(&into_any.steps()))
      .ok_or_else(|| format!("Clickable::into_any {:#x} copies no value", into_any.start))?;
   if tooltip >= size {
      return Err(format!(
         "the tooltip placement +{tooltip:#x} sits past the {size:#x}-byte Clickable"
      ));
   }
   Ok((new, size, tooltip))
}

/// `(new, field, value)`: a copy as long as a byte field's offset, the field
/// stored right after, and the call building the value before them.
fn placement(isa: Isa, func: &Func<'_>) -> Option<(usize, usize, Value)> {
   let (destination, length) = copy_regs(isa)?;
   let steps = func.steps();
   steps.iter().enumerate().find_map(|(at, step)| {
      let Op::Imm { reg, value } = step.op else {
         return None;
      };
      if reg != length {
         return None;
      }
      let field = isize::try_from(value).ok().filter(|&field| field > 0x100)?;
      // arm64 copies to a value in the frame (`add x0, sp, #n`), so the byte
      // goes to `sp + n + field`.
      let (base, start) = match isa {
         Isa::Aarch64 => {
            steps[..at].iter().rev().take(4).find_map(|step| {
               match step.op {
                  Op::Offset { reg, base, offset } if reg == destination => {
                     Some((Some(base), offset))
                  },
                  _ => None,
               }
            })?
         },
         _ => (None, 0),
      };
      let byte = start.checked_add(field)?;
      let (store, stored) =
         steps
            .iter()
            .enumerate()
            .skip(at + 1)
            .take(8)
            .find_map(|(index, step)| {
               match step.op {
                  Op::Store {
                     value,
                     base: b,
                     offset,
                     size: 1,
                  } if offset == byte && base.is_none_or(|base| base == b) => Some((index, value)),
                  _ => None,
               }
            })?;
      // arm64 stores a constant through a register it set just before, or
      // the zero register.
      let stored = match stored {
         _ if isa.is_zero(stored) => Value::Imm(0),
         Value::Reg(held) => {
            steps[at + 1..store]
               .iter()
               .rev()
               .find_map(|step| {
                  match step.op {
                     Op::Imm { reg, value } if reg == held => Some(Value::Imm(value)),
                     _ => None,
                  }
               })
               .unwrap_or(stored)
         },
         Value::Imm(_) => stored,
      };
      let new = steps[..at].iter().rev().take(12).find_map(|step| {
         match step.op {
            Op::Call(callee) => Some(callee),
            _ => None,
         }
      })?;
      Some((new, usize::try_from(field).ok()?, stored))
   })
}

/// The offsets `new` writes `0xFF` to, the `None` of a byte `Option` such as
/// the tooltip placement.
fn unset_bytes(isa: Isa, new: &Func<'_>) -> Vec<usize> {
   let mut held = HashMap::new();
   let mut moved = HashMap::new();
   let mut unset = Vec::new();
   for step in new.flat_steps() {
      match step.op {
         Op::Imm { reg, value } => {
            held.insert(reg, value);
         },
         // arm64 reaches unaligned fields through `add x9, x19, #n`.
         Op::Offset { reg, base, offset } if base != isa.sp() => {
            moved.insert(reg, offset);
         },
         Op::Store {
            value,
            base,
            offset,
            size,
         } => {
            let Some(offset) = offset.checked_add(moved.get(&base).copied().unwrap_or(0)) else {
               continue;
            };
            let value = match value {
               Value::Imm(value) => Some(value),
               Value::Reg(reg) => held.get(&reg).copied(),
            };
            let Some(value) = value else {
               continue;
            };
            unset.extend((0..usize::from(size)).filter_map(|byte| {
               let shifted = value.checked_shr(u32::try_from(byte * 8).ok()?)?;
               (shifted & 0xFF == 0xFF).then(|| usize::try_from(offset).ok()?.checked_add(byte))?
            }));
         },
         _ => {},
      }
   }
   unset
}

/// `(offset, bytes)` of the largest block `new` copies into its return slot.
/// macOS also copies a smaller one with `rep movsb` before it.
fn inner_copy(ix: &Index<'_>, new: &Func<'_>) -> Option<(usize, usize)> {
   let (destination, length) = copy_regs(ix.isa)?;
   // arm64 builds make the copy in an outlined stub.
   let steps = new.flat_steps();
   let copies = steps.iter().enumerate().filter_map(|(at, step)| {
      let Op::Offset { reg, offset, .. } = step.op else {
         return None;
      };
      if reg != destination {
         return None;
      }
      let size = steps[at + 1..].iter().take(4).find_map(|step| {
         match step.op {
            Op::Imm { reg, value } if reg == length => usize::try_from(value).ok(),
            _ => None,
         }
      })?;
      Some((usize::try_from(offset).ok()?, size))
   });
   copies.max_by_key(|&(_, size)| size)
}
