//! `Vec<T>::push`, which builders call up to 2.0.101321 and inline from
//! 2.0.101557 as a call of `RawVec::grow_one` when full and a copy.

#[cfg(desktop_locators)]
use crate::{
   index::{
      Func,
      Index,
      Op,
      Step,
      flow::{
         self,
         Regs,
         Val,
      },
   },
   locate::{
      ARG,
      copies,
      regs_of,
      seeded_steps,
   },
};

/// How a builder appends one `size`-byte item to a `Vec<T>`, laid out `[cap,
/// ptr, len]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VecPush {
   /// `fn(&mut Vec<T>, &mut T)`, moving the item in.
   Function { push: usize, size: usize },
   /// `fn(&mut Vec<T>)`, growing a full `Vec` by one. The builder then copies
   /// the item to `ptr + len * size` and steps `len` itself.
   Inline { grow: usize, size: usize },
}

impl VecPush {
   #[must_use]
   pub const fn size(self) -> usize {
      match self {
         Self::Function { size, .. } | Self::Inline { size, .. } => size,
      }
   }

   /// The function a builder calls for each item.
   #[must_use]
   pub const fn callee(self) -> usize {
      match self {
         Self::Function { push, .. } => push,
         Self::Inline { grow, .. } => grow,
      }
   }

   /// What `callee`, the function a builder calls next to each item, appends
   /// with: `grow_one` itself when it decodes as one, else a push whose size is
   /// its copy's or that of the `grow_one` it calls first.
   #[cfg(desktop_locators)]
   pub fn decode(ix: &Index<'_>, callee: usize) -> crate::Found<Self> {
      if let Some(size) = grow_one(ix, callee) {
         return Ok(Self::Inline { grow: callee, size });
      }
      let push = ix.func(callee)?;
      let steps = push.flat_steps();
      let size = copies(ix, &steps, &regs_of(ix, &steps))
         .first()
         .map(|copy| copy.len)
         .or_else(|| push.calls().first().and_then(|&grow| grow_one(ix, grow)))
         .ok_or_else(|| format!("Vec push {callee:#x} copies no fixed size"))?;
      Ok(Self::Function { push: callee, size })
   }
}

/// The item size of `RawVec::grow_one(&mut RawVec)`, which loads `cap` from
/// the struct's first word and calls the generic grow with `(raw, cap, 1,
/// align, size)`, the size on the stack on Win64.
#[cfg(desktop_locators)]
fn grow_one(ix: &Index<'_>, func: usize) -> Option<usize> {
   const SMALL: usize = 0x80;
   let grow = ix.func(func).ok().filter(|grow| grow.size() <= SMALL)?;
   let raw = ix.isa.arg(0)?;
   let steps = seeded_steps(ix, grow.flat_steps(), &[(raw, 0)]);
   let regs = regs_of(ix, &steps);
   let call = steps.iter().position(flow::calls)?;
   let arg = |index: usize| ix.isa.arg(index).map(|reg| regs[call][usize::from(reg)]);
   let cap = Val::Spilled { slot: ARG, bias: 0 };
   if arg(1)? != cap || arg(2)? != Val::Imm(1) || !matches!(arg(3)?, Val::Imm(1 | 2 | 4 | 8 | 16)) {
      return None;
   }
   let size = match ix.isa.arg(4) {
      Some(reg) => regs[call][usize::from(reg)],
      None => win64_fifth(&steps[..call], &regs, regs[call][usize::from(ix.isa.sp())])?,
   };
   match size {
      Val::Imm(size) => usize::try_from(size).ok().filter(|&size| size > 0),
      _ => None,
   }
}

/// The fifth Win64 argument, the last word stored to `[sp + 0x20]` before
/// the call.
#[cfg(desktop_locators)]
fn win64_fifth(steps: &[Step], regs: &[Regs], sp: Val) -> Option<Val> {
   let Val::Stack(sp) = sp else {
      return None;
   };
   steps.iter().zip(regs).rev().find_map(|(step, regs)| {
      let Op::Store {
         value,
         base,
         offset,
         size: 8,
      } = step.op
      else {
         return None;
      };
      let Val::Stack(at) = regs[usize::from(base)] else {
         return None;
      };
      (at + offset == sp + 0x20).then(|| flow::imm_of(value, regs).map_or(Val::Unknown, Val::Imm))
   })
}

/// One inlined push in a builder: the step indices in its flat steps of the
/// `len` load and the `grow_one` call, and the `Vec`'s stack slot.
#[cfg(desktop_locators)]
#[derive(Clone, Copy, Debug)]
pub struct InlineSite {
   pub load: usize,
   pub step: usize,
   pub vec:  isize,
}

/// Each inlined push of `grow` in `func` whose `Vec` sits in the frame.
///
/// The call takes the `Vec`'s slot, and `len` is loaded from it right before
/// and stored back one higher right after. `len` read from memory again after
/// any call is what lets a hook append there.
#[cfg(desktop_locators)]
pub fn inline_sites(ix: &Index<'_>, func: &Func<'_>, grow: usize) -> Vec<InlineSite> {
   const BEFORE: usize = 8;
   const AFTER: usize = 32;
   let Some(raw) = ix.isa.arg(0) else {
      return Vec::new();
   };
   let steps = seeded_steps(ix, func.flat_steps(), &[]);
   let regs = regs_of(ix, &steps);
   let slot = |at: usize, base| {
      match regs[at][usize::from(base)] {
         Val::Stack(stack) => Some(stack),
         _ => None,
      }
   };
   let loads = |at: usize, field: isize| {
      matches!(steps[at].op, Op::Load { base, offset, size: 8, .. }
         if slot(at, base).is_some_and(|stack| stack + offset == field))
   };
   steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         let Op::Call(target) = step.op else {
            return None;
         };
         if func.through_outlined(target) != Some(grow) {
            return None;
         }
         let Val::Stack(vec) = regs[at][usize::from(raw)] else {
            return None;
         };
         let len = vec + 16;
         let load = (at.saturating_sub(BEFORE)..at).rfind(|&before| loads(before, len))?;
         let end = (at + AFTER).min(steps.len());
         (at + 1..end).find(|&after| {
            matches!(steps[after].op, Op::Store {
               value: crate::index::Value::Reg(value),
               base,
               offset,
               size: 8,
            } if slot(after, base).is_some_and(|stack| stack + offset == len)
               && regs[after][usize::from(value)] == Val::Spilled { slot: len, bias: 1 })
         })?;
         Some(InlineSite {
            load,
            step: at,
            vec,
         })
      })
      .collect()
}
