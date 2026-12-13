//! The chat bar's button row, where `phoenix.ui.addComposerButton` draws.

use crate::{
   Found,
   index::{
      Index,
      Isa,
      LITERAL_REACH,
      Op,
      Step,
      Value,
      flow::{
         Regs,
         Val,
         walk,
      },
   },
   locate::{
      CodePatch,
      clears,
   },
   one,
};

/// The chat bar's button row render, the one function loading the gift
/// button wrapper's `gift-button.wrap` element id.
///
/// It takes five arguments and returns its `AnyElement` through the return
/// slot on every desktop.
pub fn composer_buttons(ix: &Index<'_>) -> Found<usize> {
   ix.literal(b"gift-button.wrap")
      .one("composer buttons")
      .map(|func| func.start)
}

/// The emoji button's render when it is its own component, as from build
/// 101321, with the bar's signature. `None` while `bar` names the emoji
/// button's wrapper itself.
pub fn composer_emoji(ix: &Index<'_>, bar: usize) -> Found<Option<usize>> {
   let wrappers = ix.literal(b"emoji-tooltip");
   if wrappers.iter().any(|func| func.start == bar) {
      return Ok(None);
   }
   // Its tooltip key is pooled behind other text on macOS, so any load
   // reaching the key counts, not only the closest literal start.
   let labels = ix.funcs(
      ix.text(b"CHAT_INPUT_BUTTON_INSERT_EMOJI")
         .into_iter()
         .flat_map(|hit| ix.loads_of(hit.saturating_sub(LITERAL_REACH)..hit + 1))
         .map(|(site, _)| site),
   );
   wrappers
      .and(&labels)
      .one("composer emoji button")
      .map(|func| Some(func.start))
}

/// The branch that leaves the composer's Nitro gift button out, and the
/// patch jumping there unconditionally.
///
/// After the `gift-button.wrap` id, the button's block stores `Some` (`1`) in
/// an `Option` and jumps past the `None` store, a zero stored to the stack
/// (build 2383 reloads a register between the store and the jump). The first
/// branch to just before that store skips the button. On x86 it is a `jne
/// rel32`, patched to `nop; jmp` with the same displacement, its two opcode
/// bytes in one word so the rewrite is one atomic store.
pub fn composer_gift(ix: &Index<'_>) -> Found<CodePatch> {
   /// How many steps after the id the `Some` store comes.
   const BLOCK: usize = 128;
   /// How far before the `None` store the skipped button may end.
   const SKIP: usize = 0x20;
   /// How many steps after the `Some` store its jump may come, past the
   /// register loads 101557 makes on Windows between them.
   const GAP: usize = 6;
   // Windows build gb71ec80 pools the id without a NUL, so `literal` misses it.
   let ids = ix
      .text(b"gift-button.wrap")
      .into_iter()
      .flat_map(|text| ix.loads_of(text..text + 1))
      .map(|(site, _)| site)
      .collect::<Vec<_>>();
   let id = one("gift button id", &ids)?;
   let func = ix
      .function(id)
      .ok_or("gift button has no function bounds")?;
   let steps = func.steps();
   let mut regs = Vec::<Regs>::with_capacity(steps.len());
   walk(ix.isa, &steps, |_, _, before| regs.push(*before));
   let at = steps
      .iter()
      .position(|step| step.at == id)
      .ok_or("gift button id not decoded")?;
   let stores_one = |index: usize| {
      match steps[index].op {
         Op::Store {
            value: Value::Imm(1),
            size: 8,
            ..
         } => true,
         Op::Store {
            value: Value::Reg(reg),
            size: 8,
            ..
         } => regs[index][usize::from(reg)] == Val::Imm(1),
         _ => false,
      }
   };
   let after = (at..steps.len().min(at + BLOCK).saturating_sub(1))
      .find_map(|index| {
         let next = steps[index + 1..]
            .iter()
            .take(GAP)
            .find(|step| matches!(step.op, Op::Jump(_) | Op::Call(_) | Op::Branch(_)))?;
         match next.op {
            Op::Jump(after) if stores_one(index) => Some(after),
            _ => None,
         }
      })
      .ok_or("gift button stores no Some")?;
   let none = none_store(ix, &steps, &regs, after)?;
   let skips = |target: usize| (none.saturating_sub(SKIP)..=none).contains(&target);
   let first = steps
      .iter()
      .take_while(|step| step.at < none)
      .position(|step| matches!(step.op, Op::Branch(target) if skips(target)))
      .ok_or_else(|| format!("no branch skips the gift button before {none:#x}"))?;
   let Op::Branch(target) = steps[first].op else {
      return Err("the gift button skip is no branch".to_owned());
   };
   let site = steps[first].at;
   if let Isa::X86_64 { .. } = ix.isa {
      // From 101557 Linux tests three flags in a row, each skipping the button
      // with its own `jne`, and any of them taken always skips it.
      let patchable = |at: usize| ix.image.read(at, 2) == Some(&[0x0F, 0x85][..]) && at % 8 != 7;
      let jne = steps[first..]
         .iter()
         .take_while(|step| {
            !matches!(step.op, Op::Branch(to) | Op::Jump(to) if to != target)
               && !matches!(step.op, Op::Call(_) | Op::Ret)
         })
         .filter(|step| step.op == Op::Branch(target))
         .map(|step| step.at)
         .find(|&at| patchable(at))
         .ok_or_else(|| format!("the gift button branch at {site:#x} is no patchable jne"))?;
      return CodePatch::at(ix, jne, &[0x90, 0xE9]);
   }
   let delta = target.cast_signed() - site.cast_signed();
   if delta % 4 != 0 || !(-(1 << 27)..(1 << 27)).contains(&delta) {
      return Err(format!("gift button branch at {site:#x} out of B range"));
   }
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "checked 26-bit signed word offset"
   )]
   let jump = 0x1400_0000 | (((delta >> 2) as u32) & 0x03FF_FFFF);
   CodePatch::at(ix, site, &jump.to_le_bytes())
}

/// The `None` store, a zero stored to the stack, that ends just before the
/// `Some` branch's jump target `after`.
fn none_store(ix: &Index<'_>, steps: &[Step], regs: &[Regs], after: usize) -> Found<usize> {
   /// How many register loads may sit between the store and the jump's
   /// target, where Windows 2.0.100825 reloads a register, 2.0.101321
   /// zeroes one and 2.0.101557's macOS x64 also spills one.
   const RELOADS: usize = 3;
   let end = steps
      .iter()
      .position(|step| step.at + usize::from(step.len) == after)
      .ok_or_else(|| format!("gift button jumps to {after:#x}, between steps"))?;
   (end.saturating_sub(RELOADS)..=end)
      .rev()
      .take_while(|&index| {
         index == end
            || (index + 1..=end).all(|later| {
               match steps[later].op {
                  Op::Load { .. } | Op::Imm { .. } => true,
                  Op::Store {
                     value: Value::Reg(_),
                     base,
                     ..
                  } => matches!(regs[later][usize::from(base)], Val::Stack(_)),
                  _ => false,
               }
            })
      })
      .find(|&index| {
         let (base, size) = match steps[index].op {
            Op::Store {
               value, base, size, ..
            } if value == Value::Imm(0) || Some(value) == ix.isa.zero().map(Value::Reg) => {
               (base, size)
            },
            _ => {
               let Some((base, _, size)) = clears(ix, &steps[index]) else {
                  return false;
               };
               (base, size)
            },
         };
         size == 8 && matches!(regs[index][usize::from(base)], Val::Stack(_))
      })
      .map(|index| steps[index].at)
      .ok_or_else(|| format!("gift button jumps to {after:#x}, after no None store"))
}
