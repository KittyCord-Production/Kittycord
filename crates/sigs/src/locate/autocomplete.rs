//! The composer's autocomplete state and the layout of its mention suggestion.

use std::collections::{
   BTreeSet,
   HashMap,
};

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
      Step,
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

/// Whether the copy at `at` fills the slot the builder returns: from 2.0.101557
/// on Linux the slot stays in a callee-saved register across paths, so only the
/// `mov rdi, reg; memcpy; mov rax, reg; ret` around the copy names it.
fn copies_returned(ix: &Index<'_>, steps: &[Step], at: usize) -> bool {
   let Some(dest) = ix.isa.arg(0) else {
      return false;
   };
   let ret = ix.isa.ret();
   let Some(slot) = steps[..at].iter().rev().take(4).find_map(|step| {
      match step.op {
         Op::Move { dst, src } if dst == dest => Some(src),
         _ => None,
      }
   }) else {
      return false;
   };
   let tail = &steps[at + 1..];
   let Some(end) = tail.iter().position(|step| step.op == Op::Ret) else {
      return false;
   };
   tail[..end]
      .iter()
      .all(|step| !matches!(step.op, Op::Call(_) | Op::Jump(_) | Op::Branch(_)))
      && tail[..end]
         .iter()
         .any(|step| step.op == Op::Move { dst: ret, src: slot })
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
            let into_out = match copy.dest {
               Val::Spilled { slot, bias: 0 } => saved_out.contains(&slot),
               _ => copies_returned(ix, &steps, copy.step),
            };
            let Val::Stack(src) = copy.src else {
               return None;
            };
            into_out.then_some((copy.len, src))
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
   let (label, insert, absent) = labelled_drop(ix, &steps, build, item_size)?;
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
         } else if ins.mnemonic() == Mnemonic::Cmp
            && trigger_field.is_some()
            && query.is_none()
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_index() == Register::None
            && ins.op1_kind() == OpKind::Register
            && ins.op1_register().is_gpr64()
         {
            // From 2.0.101557 the query's equality is inlined, comparing its
            // length first.
            let len = field(
               i,
               Reg::try_from(ins.memory_base().number()).ok()?,
               isize::try_from(ins.memory_displacement64().cast_signed()).ok()?,
            )?;
            query = Some(len.checked_sub(16)?);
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

/// The label, insert and absent fields of the item drop whose insert String
/// a mention rewrites, which tells it from other drops of the same size.
fn labelled_drop(
   ix: &Index<'_>,
   steps: &[crate::index::Step],
   build: usize,
   size: usize,
) -> Found<(usize, usize, Vec<usize>)> {
   let rewrites = |at| rewrites_mention(ix, steps, at);
   let mut drops = item_drops(ix, build, size);
   let picks = drops
      .iter()
      .enumerate()
      .filter_map(|(at, drop)| {
         let [first, second] = drop.strings;
         match (rewrites(first), rewrites(second)) {
            (false, true) => Some((at, first, second)),
            (true, false) => Some((at, second, first)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let [(at, label, insert)] = picks[..] else {
      return Err(format!("autocomplete item drops: {drops:x?}"));
   };
   Ok((label, insert, drops.swap_remove(at).absent))
}

/// How deep [`item_drops`] looks below the builder for the item's drop glue.
const DROP_DEPTH: usize = 4;

/// The item's owned fields, read off `drop_in_place::<AutocompleteItem>`,
/// which the builder reaches when it replaces the previous items. Its body
/// is one call per field with the field's address:
///
/// ```text
/// drop(item): string(item + 0x10); option(item + 0x40); ..; string(item + 0x28);
///             ..; jmp avatar(item + 0x100)
/// option(s):  cmp qword [s], -1; jne string
/// avatar(a):  cmp qword [a + 8], -1; je ret; a += 8; jmp string
/// ```
///
/// From 2.0.101557 the option drops are inlined as `cmp qword [item + at],
/// -1; je next; string(item + at)`.
#[derive(Debug, PartialEq, Eq)]
struct ItemDrop {
   /// The two plain `String`s, label and insert in some order.
   strings: [usize; 2],
   /// Words set to `u64::MAX` for an absent field.
   absent:  Vec<usize>,
}

fn item_drops(ix: &Index<'_>, build: usize, size: usize) -> Vec<ItemDrop> {
   let mut seen = BTreeSet::new();
   let mut frontier = vec![build];
   let mut found = Vec::new();
   for _ in 0..DROP_DEPTH {
      let mut next = Vec::new();
      for func in frontier.into_iter().filter_map(|at| ix.func(at).ok()) {
         for callee in func.calls() {
            if seen.insert(callee) {
               next.push(callee);
               found.extend(drop_glue(ix, callee, size));
            }
         }
      }
      frontier = next;
   }
   found.dedup();
   found
}

/// `func` as an item drop, when every call it makes drops one field.
fn drop_glue(ix: &Index<'_>, func: usize, size: usize) -> Option<ItemDrop> {
   let func = ix.func(func).ok()?;
   let item = ix.isa.arg(0)?;
   let steps = seeded_steps(ix, func.flat_steps(), &[(item, 0)]);
   let regs = regs_of(ix, &steps);
   // Win64 spills the item to its frame and reloads it before each call.
   let mut spills = HashMap::new();
   let mut fields = Vec::new();
   let mut guard = None;
   for (step, regs) in steps.iter().zip(&regs) {
      let field = |value: Val| {
         match value {
            Val::Spilled { slot, bias } => spills.get(&slot).map(|&at: &isize| at + bias),
            _ => arg_offset(value),
         }
      };
      if let Op::Store {
         value: Value::Reg(src),
         base,
         offset,
         size: 8,
      } = step.op
         && let Val::Stack(frame) = regs[usize::from(base)]
         && arg_offset(regs[usize::from(base)]).is_none()
         && let Some(at) = arg_offset(regs[usize::from(src)])
      {
         spills.insert(frame + offset, at);
         continue;
      }
      let (callee, tail) = match step.op {
         Op::Call(target) => (target, false),
         Op::Jump(target) if !(func.start..func.end).contains(&target) => (target, true),
         Op::CmpMem {
            base,
            offset,
            size: 8,
            value: u64::MAX,
         } => {
            guard = field(regs[usize::from(base)]).and_then(|at| at.checked_add(offset));
            continue;
         },
         Op::Ret => break,
         _ => continue,
      };
      let field = usize::try_from(field(regs[usize::from(item)])?).ok()?;
      let guard = guard.take().and_then(|at| usize::try_from(at).ok());
      fields.push((field, func.through_outlined(callee)?, guard));
      if tail {
         break;
      }
   }
   let callees = fields
      .iter()
      .map(|&(_, callee, _)| callee)
      .collect::<BTreeSet<_>>();
   let string = only(
      callees
         .iter()
         .copied()
         .filter(|&callee| niche_at(ix, callee).is_none())
         .collect(),
      "",
   )
   .ok()?;
   let mut strings = Vec::new();
   let mut absent = Vec::new();
   for (field, callee, guard) in fields {
      if callee == string {
         match guard {
            Some(at) if at == field => absent.push(at),
            Some(_) => return None,
            None => strings.push(field),
         }
         continue;
      }
      let niche = niche_at(ix, callee)?;
      if !reaches(ix, callee, string) {
         return None;
      }
      absent.push(field.checked_add(niche)?);
   }
   let strings: [usize; 2] = strings.try_into().ok()?;
   let mut spans = strings
      .iter()
      .chain(&absent)
      .map(|&at| (at, 8))
      .collect::<Vec<_>>();
   if absent.len() < 2 || ranges(size, &mut spans).is_err() {
      return None;
   }
   absent.sort_unstable();
   Some(ItemDrop { strings, absent })
}

/// Whether `func` calls, jumps or branches to `target`.
fn reaches(ix: &Index<'_>, func: usize, target: usize) -> bool {
   ix.func(func).is_ok_and(|func| {
      func.steps().iter().any(
         |step| matches!(step.op, Op::Call(at) | Op::Jump(at) | Op::Branch(at) if at == target),
      )
   })
}

/// Where a field drop tests its absent niche, as an offset from the address it
/// takes: `cmp qword [field + niche], -1` before anything else it calls.
fn niche_at(ix: &Index<'_>, func: usize) -> Option<usize> {
   const HEAD: usize = 6;
   let field = ix.isa.arg(0)?;
   let steps = seeded_steps(ix, ix.func(func).ok()?.head(HEAD), &[(field, 0)]);
   let regs = regs_of(ix, &steps);
   steps.iter().zip(&regs).find_map(|(step, regs)| {
      match step.op {
         Op::CmpMem {
            base,
            offset,
            size: 8,
            value: u64::MAX,
         } => usize::try_from(arg_offset(regs[usize::from(base)])?.checked_add(offset)?).ok(),
         _ => None,
      }
   })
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
/// 100825 with `sub tag, 1` and a `cmov` of zero on borrow, then `test`,
/// which 2.0.101557 loads as `mov tag, [items + index]`.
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
   let loads = |at: usize, tag: Reg| {
      matches!(steps[at].op,
         Op::Load { reg, offset: 0, size: 8, .. }
         | Op::LoadIndexed { reg, offset: 0, size: 8, .. } if reg == tag)
   };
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
