//! The composer's autocomplete state and its serializable mention suggestion.

use std::collections::BTreeSet;

use iced_x86::{
   Decoder,
   DecoderOptions,
   Mnemonic,
   OpKind,
   Register,
};

use crate::{
   Found,
   index::{
      Func,
      Index,
      Native,
      Op,
      Reg,
      Value,
      flow::{
         self,
         Val,
      },
   },
   locate::{
      arg_offset,
      copies,
      regs_of,
      seeded_steps,
      serde_layout,
   },
   one,
   only,
};

const STRING: usize = 3 * size_of::<u64>();

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Autocomplete {
   pub build:      usize,
   pub state_size: usize,
   pub none:       u32,
   pub trigger:    usize,
   pub query:      usize,
   pub items:      usize,
   pub item_size:  usize,
   pub label:      usize,
   pub insert:     usize,
   /// First words set to the absent niche, including a nested server avatar
   /// when present.
   pub absent:     Vec<usize>,
}

fn ranges(size: usize, fields: &mut [(usize, usize)]) -> Found<()> {
   fields.sort_unstable();
   let mut end = 0;
   for &(at, len) in fields.iter() {
      if at < end || at.checked_add(len).is_none_or(|next| next > size) {
         return Err(format!(
            "autocomplete: invalid {len}-byte field at {at} in {size} bytes"
         ));
      }
      end = at + len;
   }
   Ok(())
}

/// Both x64 builders take twelve integer-class words, including the return
/// slot. The original slot is saved in the prologue and receives the final
/// state copy.
pub fn autocomplete(ix: &Index<'_>) -> Found<Autocomplete> {
   let func = builder(ix)?;
   let build = func.start;
   if crate::locate::stack_arity(ix, &func) != Some(12) {
      return Err("autocomplete builder argument count changed".into());
   }
   let first = ix.isa.arg(0).ok_or("no return slot")?;
   let steps = seeded_steps(ix, func.flat_steps(), &[(first, 0)]);
   let regs = regs_of(ix, &steps);
   let saved_out = steps
      .iter()
      .zip(&regs)
      .filter_map(|(step, regs)| {
         let Op::Store {
            value: Value::Reg(src),
            base,
            offset,
            size: 8,
         } = step.op
         else {
            return None;
         };
         let Val::Stack(base) = regs[usize::from(base)] else {
            return None;
         };
         (arg_offset(regs[usize::from(src)]) == Some(0)).then_some(base + offset)
      })
      .collect::<BTreeSet<_>>();
   let (state_size, src) = only(
      copies(ix, &steps, &regs)
         .into_iter()
         .filter_map(|copy| {
            let Val::Spilled { slot, bias: 0 } = copy.dest else {
               return None;
            };
            let Val::Stack(src) = regs[copy.step][6] else {
               return None;
            };
            (saved_out.contains(&slot)
               && matches!(steps[copy.step].native, Native::X86(Mnemonic::Movsb)))
            .then_some((copy.len, src))
         })
         .collect(),
      "autocomplete return copy",
   )?;
   let none = only(
      steps
         .iter()
         .zip(&regs)
         .filter_map(|(step, regs)| {
            let Op::CmpMem {
               base,
               offset,
               size: 4,
               value,
            } = step.op
            else {
               return None;
            };
            (regs[usize::from(base)] == Val::Stack(src.checked_sub(offset)?)).then_some(value)
         })
         .collect(),
      "autocomplete empty discriminant",
   )?;
   let callees = func.calls().into_iter().collect::<BTreeSet<_>>();
   let (trigger, query, items, item_size) = only(
      callees
         .into_iter()
         .filter_map(|at| selection(ix, &ix.func(at).ok()?))
         .collect(),
      "autocomplete selection",
   )?;
   ranges(state_size, &mut [
      (0, 4),
      (trigger, 4),
      (query, STRING),
      (items, STRING),
   ])?;
   let (label, insert, absent) = mention(ix, item_size)?;
   if !rewrites_mention(ix, &steps, insert) {
      return Err("zero item is not a mention suggestion".into());
   }
   Ok(Autocomplete {
      build,
      state_size,
      none: u32::try_from(none).map_err(|e| e.to_string())?,
      trigger,
      query,
      items,
      item_size,
      label,
      insert,
      absent,
   })
}

fn builder<'a>(ix: &'a Index<'a>) -> Found<Func<'a>> {
   let candidates = ix
      .source("autocomplete_query.rs")
      .iter()
      .filter_map(|func| {
         let triggers: BTreeSet<_> = func
            .steps()
            .iter()
            .filter_map(|step| {
               match step.op {
                  Op::Cmp { value, .. } | Op::CmpMem { value, .. } => Some(value),
                  _ => None,
               }
            })
            .collect();
         b"#:@"
            .iter()
            .all(|&c| triggers.contains(&u64::from(c)))
            .then_some(func.start)
      })
      .collect::<Vec<_>>();
   ix.func(one("autocomplete builder", &candidates)?)
}

/// selected(previous, trigger, query, items) compares the previous trigger and
/// query, then scales the previous items' length by the item stride. Reading
/// the callee works both when the new items slice is in registers and when
/// Win64 puts it on the stack.
fn selection(ix: &Index<'_>, func: &Func<'_>) -> Option<(usize, usize, usize, usize)> {
   let (prev, trigger) = (ix.isa.arg(0)?, ix.isa.arg(1)?);
   let steps = seeded_steps(ix, func.head(48), &[(prev, 0)]);
   let regs = regs_of(ix, &steps);
   let field = |i: usize, base: Reg, offset: isize| {
      usize::try_from(arg_offset(regs[i][usize::from(base)])?.checked_add(offset)?).ok()
   };
   let mut trigger_field = None;
   let mut query = None;
   for (i, step) in steps.iter().enumerate().skip(1) {
      if trigger_field.is_some() && query.is_none() && flow::calls(step) {
         query = field(i, prev, 0);
         query?;
      } else if matches!(step.native, Native::X86(Mnemonic::Cmp | Mnemonic::Imul)) {
         let code = ix.image.read(step.at, usize::from(step.len))?;
         let ins = Decoder::new(64, code, DecoderOptions::NONE).decode();
         if ins.mnemonic() == Mnemonic::Cmp
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_index() == Register::None
            && ins.op1_kind() == OpKind::Register
            && ins.op1_register().is_gpr32()
            && ins.op1_register().number() == usize::from(trigger)
            && query.is_none()
         {
            trigger_field = field(
               i,
               Reg::try_from(ins.memory_base().number()).ok()?,
               isize::try_from(ins.memory_displacement64().cast_signed()).ok()?,
            );
         } else if ins.mnemonic() == Mnemonic::Imul
            && query.is_some()
            && ins.op_count() == 3
            && ins.op1_kind() == OpKind::Register
            && ins.op1_register().is_gpr64()
         {
            let Val::Spilled { slot, bias: 0 } = regs[i][ins.op1_register().number()] else {
               return None;
            };
            let len = usize::try_from(arg_offset(Val::Stack(slot))?).ok()?;
            let ptr = len.checked_sub(8)?;
            if !steps[..i].iter().enumerate().any(|(j, step)| {
               matches!(step.op,
               Op::Load {base, offset, size: 8, ..} if field(j, base, offset) == Some(ptr))
            }) {
               return None;
            }
            return Some((
               trigger_field?,
               query?,
               ptr.checked_sub(8)?,
               usize::try_from(ins.immediate(2)).ok()?,
            ));
         }
      }
   }
   None
}

fn mention(ix: &Index<'_>, size: usize) -> Found<(usize, usize, Vec<usize>)> {
   const OPTIONS: [&[u8]; 8] = [
      b"secondary",
      b"avatar",
      b"surrogate",
      b"section",
      b"mention",
      b"discriminator",
      b"static_route",
      b"avatar_discriminator",
   ];
   let func = serde_layout::serializer(ix, b"AutocompleteItem", &[b"name", b"insert"])?;
   let steps = func.steps();
   let offset = |name| serde_layout::offset(ix, &steps, name);
   let ser = |name| serde_layout::field_serializer(ix, &steps, name);
   let (label, insert) = (offset(b"name")?, offset(b"insert")?);
   let string = ser(b"name")?;
   if string != ser(b"insert")? || !serde_layout::serializes_string(ix, string)? {
      return Err("autocomplete name or insert String changed".into());
   }
   let option = ser(b"secondary")?;
   let compared = |serializer, disp, width, imm| -> Found<()> {
      let value = ix.isa.arg(3).ok_or("no serde value register")?;
      let steps = seeded_steps(ix, ix.func(serializer)?.steps(), &[(value, 0)]);
      if steps.iter().zip(regs_of(ix, &steps)).any(|(step, regs)| matches!(step.op,
         Op::CmpMem {base, offset, size, value}
         if size == width && value == imm && arg_offset(regs[usize::from(base)]).and_then(|base| base.checked_add(offset)) == Some(disp))) {
         Ok(())
      } else { Err("autocomplete optional field niche changed".into()) }
   };
   compared(option, 0, 8, u64::MAX)?;
   // Both Option integers test their tag against Some (1). Option<bool> uses 2 for
   // None, so zero is a valid false for it and for the plain animated flag.
   compared(ser(b"id")?, 0, 4, 1)?;
   compared(ser(b"color")?, 0, 4, 1)?;
   compared(ser(b"bot")?, 0, 1, 2)?;
   let kind = ix
      .func(ser(b"kind")?)?
      .calls()
      .into_iter()
      .filter_map(|at| ix.func(at).ok())
      .any(|kind| serde_layout::variant(ix, kind, b"user") == Ok(0));
   if !kind {
      return Err("autocomplete user kind changed".into());
   }
   let id = offset(b"id")?;
   let mut fields = vec![
      (id, 16),
      (label, STRING),
      (insert, STRING),
      (offset(b"color")?, 8),
      (offset(b"animated")?, 1),
      (offset(b"bot")?, 1),
      (offset(b"kind")?, 1),
   ];
   let mut absent = Vec::new();
   for key in OPTIONS {
      if ser(key)? != option {
         return Err("autocomplete optional String changed".into());
      }
      let at = offset(key)?;
      fields.push((at, STRING));
      absent.push(at);
   }
   if let Ok(server) = offset(b"server_avatar") {
      compared(ser(b"server_avatar")?, 8, 8, u64::MAX)?;
      fields.push((server, 32));
      absent.push(server.checked_add(8).ok_or("invalid server avatar")?);
   }
   let count = ix.isa.arg(3).ok_or("no serde field count")?;
   let regs = regs_of(ix, &steps);
   let declared = steps
      .iter()
      .position(flow::calls)
      .ok_or("no struct serialization")?;
   if id != 0 || regs[declared][usize::from(count)] != Val::Imm(fields.len() as u64) {
      return Err("autocomplete item has an unknown field or ID niche".into());
   }
   ranges(size, &mut fields)?;
   // The only unused bytes are trailing alignment padding. Unknown fields fail
   // closed.
   if !size.is_multiple_of(8)
      || fields.windows(2).any(|f| f[0].0 + f[0].1 != f[1].0)
      || fields
         .last()
         .is_none_or(|&(at, len)| size - (at + len) >= 8)
   {
      return Err("autocomplete item contains unaccounted storage".into());
   }
   Ok((label, insert, absent))
}

/// The builder refreshes a mention's insert String. Its loop maps both
/// Option<id> tags (0 and 1) to the same arm, then drops the old String at the
/// serialized insert offset.
fn rewrites_mention(ix: &Index<'_>, steps: &[crate::index::Step], insert: usize) -> bool {
   let Some(first) = ix.isa.arg(0) else {
      return false;
   };
   (0..steps.len()).any(|je| {
      let Some(target) = tag_arm(ix, steps, je) else {
         return false;
      };
      let Ok(start) = steps.binary_search_by_key(&target, |step| step.at) else {
         return false;
      };
      steps[start..].iter().take(36).enumerate().any(|(n, step)| {
         let Some(reg) = insert_address(ix, step, insert) else {
            return false;
         };
         let mut arg = reg == first;
         for next in steps.iter().skip(start + n + 1).take(5) {
            if flow::calls(next) {
               return arg;
            }
            if next.writes & (1 << first) != 0 {
               arg = matches!(next.op, Op::Move {dst, src} if dst == first && src == reg);
            }
         }
         false
      })
   })
}

/// Where the `je` at `steps[je]` goes when the tag loaded just before it is 0
/// or 1. Build 2498 folds the tags with `cmp tag, 1; adc tag, -1`; build
/// 100825 with `sub tag, 1` and a `cmov` of zero on borrow, then `test`.
fn tag_arm(ix: &Index<'_>, steps: &[crate::index::Step], je: usize) -> Option<usize> {
   let Op::Branch(target) = steps[je].op else {
      return None;
   };
   if !matches!(steps[je].native, Native::X86(Mnemonic::Je)) {
      return None;
   }
   let decode = |step: &crate::index::Step| {
      let code = ix.image.read(step.at, usize::from(step.len))?;
      Some(Decoder::new(64, code, DecoderOptions::NONE).decode())
   };
   let loads = |at: usize, tag: Reg| matches!(steps[at].op, Op::Load { reg, offset: 0, size: 8, .. } if reg == tag);
   let reg = |r: Register| Reg::try_from(r.number()).ok();
   let prev = je.checked_sub(1)?;
   let last = decode(&steps[prev])?;
   if last.mnemonic() == Mnemonic::Adc {
      let tag = reg(last.op0_register())?;
      let cmp = prev.checked_sub(1)?;
      let load = cmp.checked_sub(1)?;
      return (last.op1_kind() == OpKind::Immediate8to64
         && last.immediate(1) == u64::MAX
         && matches!(steps[cmp].op, Op::Cmp { reg, value: 1 } if reg == tag)
         && loads(load, tag))
      .then_some(target);
   }
   if last.mnemonic() != Mnemonic::Test
      || last.op0_kind() != OpKind::Register
      || last.op0_register() != last.op1_register()
   {
      return None;
   }
   let folded = reg(last.op0_register())?;
   let window = prev.saturating_sub(4)..prev;
   let cmov = window.clone().rev().find(|&at| {
      decode(&steps[at]).is_some_and(|ins| {
         matches!(ins.mnemonic(), Mnemonic::Cmovae | Mnemonic::Cmovb)
            && reg(ins.op0_register()) == Some(folded)
      })
   })?;
   (window.start..cmov)
      .any(|at| {
         decode(&steps[at]).is_some_and(|ins| {
            let Some(tag) = reg(ins.op0_register()) else {
               return false;
            };
            ins.mnemonic() == Mnemonic::Sub
               && ins.op1_kind() == OpKind::Immediate8to64
               && ins.immediate(1) == 1
               && at > 0
               && loads(at - 1, tag)
         })
      })
      .then_some(target)
}

/// The register `step` points at an item's insert String: `add reg, insert`
/// after the item's address, or the `lea reg, [items + index + insert]` macOS
/// x64 folds that into.
fn insert_address(ix: &Index<'_>, step: &crate::index::Step, insert: usize) -> Option<Reg> {
   if let Op::Offset { reg, base, offset } = step.op {
      return (reg == base && usize::try_from(offset) == Ok(insert)).then_some(reg);
   }
   if !matches!(step.native, Native::X86(Mnemonic::Lea)) {
      return None;
   }
   let bytes = ix.image.read(step.at, usize::from(step.len))?;
   let lea = Decoder::new(64, bytes, DecoderOptions::NONE).decode();
   if lea.memory_index() == Register::None
      || lea.memory_displacement64() != u64::try_from(insert).ok()?
   {
      return None;
   }
   Reg::try_from(lea.op0_register().full_register().number()).ok()
}

#[cfg(test)]
mod tests {
   use super::ranges;

   #[test]
   fn complete_fields_fit_without_aliasing() {
      assert!(ranges(32, &mut [(8, 24), (0, 4)]).is_ok());
      assert!(ranges(3, &mut [(0, 4)]).is_err());
      assert!(ranges(32, &mut [(9, 24)]).is_err());
      assert!(ranges(64, &mut [(8, 24), (16, 24)]).is_err());
      assert!(ranges(usize::MAX, &mut [(usize::MAX - 1, 24)]).is_err());
   }
}
