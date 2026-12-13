//! What a Discord function Sunbird calls does with the arguments Sunbird
//! passes it, checked against how Sunbird calls it.
//!
//! A build that reorders, inserts or boxes an argument keeps the function's
//! name and callers, so its locator still resolves it, and Sunbird's call then
//! hands it a length where it now reads through a pointer, or never fills the
//! return slot Sunbird reads back. Either crashes Discord in its own code with
//! no Sunbird frame on the stack. [`Abi::check`] turns both into a locator
//! error. It only claims what the callee's own instructions show, so an
//! argument it forwards or uses in a way [`Op`] leaves out makes no claim.

use crate::{
   Found,
   index::{
      Index,
      Op,
      Reg,
      Step,
      Value,
      flow,
   },
};

/// How Sunbird passes one integer argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
   /// A pointer or reference.
   Ptr,
   /// A length, count, hash or flag, never a pointer.
   Scalar,
}

/// How Sunbird calls a Discord function: whether it passes a return slot,
/// then each integer argument after it, as the function's Rust type in the
/// runtime declares them.
#[derive(Clone, Copy, Debug)]
pub struct Abi {
   sret: bool,
   args: &'static [Arg],
}

impl Abi {
   /// A call that passes a return slot first.
   #[must_use]
   pub const fn sret(args: &'static [Arg]) -> Self {
      Self { sret: true, args }
   }

   /// A call with no return slot.
   #[must_use]
   pub const fn plain(args: &'static [Arg]) -> Self {
      Self { sret: false, args }
   }

   /// Whether `func`, Discord's `name`, still takes its arguments the way
   /// `self` passes them.
   pub fn check(self, ix: &Index<'_>, name: &str, func: usize) -> Found<()> {
      let steps = ix.func(func)?.flat_steps();
      let shift = usize::from(self.sret && ix.isa.arg(0) == Some(ix.isa.sret()));
      if self.sret && !touched(ix, &steps, ix.isa.sret()) {
         return Err(format!(
            "{name} {func:#x} never writes the return slot Kittycord passes it"
         ));
      }
      for (index, arg) in self.args.iter().enumerate() {
         if *arg != Arg::Scalar {
            continue;
         }
         let Some(reg) = ix.isa.arg(index + shift) else {
            break;
         };
         if let Some(at) = flow::dereferenced(ix.isa, &steps, reg) {
            return Err(format!(
               "{name} {func:#x} reads through its argument {index} at {at:#x}, where Kittycord \
                passes a length"
            ));
         }
      }
      Ok(())
   }
}

/// Whether `steps` use what `entry` held on entry at all: through it, store
/// it, copy it, or still hold it at a call or a jump out, which passes it on.
fn touched(ix: &Index<'_>, steps: &[Step], entry: Reg) -> bool {
   let mut used = false;
   flow::follow(ix.isa, steps, entry, |step, holds| {
      used |=
         match step.op {
            Op::Move { src, .. } => holds(src),
            Op::Store {
               value: Value::Reg(value),
               ..
            } => holds(value),
            Op::StorePair { values, .. } => values.iter().any(|&value| holds(value)),
            Op::Offset { base, .. } => holds(base),
            op => flow::base(op).is_some_and(holds),
         } || ((flow::calls(step) || matches!(step.op, Op::Jump(_)) || flow::jumps_away(step))
            && (0..32).any(holds));
   });
   used
}
