//! The build-expiry killswitch: `types-foundation`'s `build_expiry` state,
//! the one answer every consumer of the build stamp reads.
//!
//! From the connection that drops the socket once the stamp is 14 days old
//! to the "This build expires in 7 days" nag and the "Build expired"
//! screen.

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Op,
      Step,
      Value,
      flow::{
         self,
         Val,
      },
   },
   locate::x86_frame,
};

/// 14 days in milliseconds, added to the build stamp for the expiry instant.
const EXPIRY: u64 = 14 * 86_400_000;
/// 7 days in milliseconds, when the nag starts.
const NAG: u64 = 7 * 86_400_000;
/// The release channel the function dispatches on first, `+0x11` or `+0x12`
/// on the newer struct.
const CHANNEL: [isize; 2] = [0x11, 0x12];
/// How far into the function the channel compare sits: x86 tests alpha (3)
/// or ranges over the channels, arm64 walks 1, 2 and 3.
const OPENING: usize = 8;

/// `build_expiry`'s state function and its own "not expiring" tail.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct BuildExpiry {
   /// Where the runtime writes the tail: the function's entry, or the branch
   /// in a straight-line head that zeroes the tag and skips the tail.
   pub state: usize,
   /// Where the tail storing the "not expiring" tag and returning starts. It
   /// reads nothing relative to where it runs, so its bytes work at `state`.
   pub tail:  usize,
   pub len:   usize,
}

/// Finds [`BuildExpiry`] among what the functions panicking in
/// `build_expiry.rs` call, two calls deep.
///
/// The state function opens on a compare of the release channel, holds the
/// 14- and 7-day constants, and ends one arm storing the zero tag through the
/// return slot (or zeroing the return register) and returning: that arm is
/// the tail the rewrite copies to its entry, read from the shipped code rather
/// than assumed. Windows 0.1.0.2383 zeroes the tag on entry and branches past
/// the tail, so there the tail goes over that branch.
pub fn state(ix: &Index<'_>) -> Found<BuildExpiry> {
   let callees = |func: &Func<'_>| {
      func
         .calls()
         .into_iter()
         .filter_map(|callee| ix.function(callee).filter(|func| func.start == callee))
         .collect::<Vec<_>>()
   };
   let mut near = ix
      .source("build_expiry.rs")
      .iter()
      .flat_map(callees)
      .collect::<Vec<_>>();
   near.extend(near.iter().flat_map(callees).collect::<Vec<_>>());
   // 101056 calls the state only beside its in-register twin, from functions
   // that no longer panic in `build_expiry.rs`.
   let beside = near
      .iter()
      .filter(|func| holds(&func.steps(), EXPIRY) && holds(&func.steps(), NAG))
      .flat_map(|func| func.callers().iter().flat_map(callees).collect::<Vec<_>>())
      .collect::<Vec<_>>();
   near.extend(beside);
   near.sort_unstable_by_key(|func| func.start);
   near.dedup_by_key(|func| func.start);
   let found = near
      .iter()
      .filter(|func| opens(&func.head(OPENING)))
      .filter_map(|func| expiry(ix, func))
      .collect::<Vec<_>>();
   crate::one("build expiry state", &found)
}

/// A one-byte load of the channel, then a compare on it, or a compare of
/// the channel in place.
fn opens(head: &[Step]) -> bool {
   if head.iter().any(
      |step| matches!(step.op, Op::CmpMem { offset, size: 1, .. } if CHANNEL.contains(&offset)),
   ) {
      return true;
   }
   let Some(load) = head.iter().position(|step| {
      matches!(step.op, Op::Load { offset, size: 1, .. } if CHANNEL.contains(&offset))
   }) else {
      return false;
   };
   head[load..]
      .iter()
      .any(|step| matches!(step.op, Op::Cmp { .. }))
}

/// Whether `steps` hold `want`. x86 adds the 14 days to a register and
/// compares with the 7; arm64 builds both with `mov` and `movk`.
fn holds(steps: &[Step], want: u64) -> bool {
   steps.iter().any(|step| {
      match step.op {
         Op::Imm { value, .. } | Op::Cmp { value, .. } => value == want,
         Op::Offset { offset, .. } => u64::try_from(offset).is_ok_and(|offset| offset == want),
         _ => false,
      }
   })
}

fn expiry(ix: &Index<'_>, func: &Func<'_>) -> Option<BuildExpiry> {
   let steps = func.steps();
   if !holds(&steps, EXPIRY) || !holds(&steps, NAG) {
      return None;
   }
   let slot = ix.isa.slot()?;
   let mut tails = Vec::new();
   flow::walk(ix.isa, &steps, |at, step, regs| {
      let zero = match step.op {
         Op::Store {
            value,
            base,
            offset: 0,
            size: 4,
         } if base == slot => {
            match value {
               Value::Imm(value) => value == 0,
               Value::Reg(reg) => {
                  ix.isa.zero() == Some(reg) || regs[usize::from(reg)] == Val::Imm(0)
               },
            }
         },
         _ => false,
      };
      if zero {
         tails.push(at);
      }
   });
   let zero = ix.isa.zero();
   // Linux x86-64 0.1.0.2334 returns the state in registers: zeroing the
   // return register and returning is the tail. macOS x86-64 keeps frame
   // pointers, so its tail pops rbp and goes after the entry's frame setup.
   let frame = match ix.isa {
      Isa::X86_64 { .. } => x86_frame(ix, &steps),
      _ => 0,
   };
   let in_register = || {
      if frame > 0 {
         let site = steps[frame - 1].at + usize::from(steps[frame - 1].len);
         return steps.windows(3).find_map(|three| {
            (three[0].op == (Op::Imm { reg: 0, value: 0 })
               && ix.image.read(three[1].at, 1) == Some(&[0x5D][..])
               && three[2].op == Op::Ret)
               .then(|| {
                  let len = three.iter().map(|step| usize::from(step.len)).sum();
                  (Some(site), three[0].at, len)
               })
         });
      }
      steps.windows(2).find_map(|pair| {
         matches!((pair[0].op, pair[1].op), (Op::Imm { reg: 0, value: 0 }, Op::Ret))
            .then(|| (None, pair[0].at, usize::from(pair[0].len) + usize::from(pair[1].len)))
      })
   };
   let found = tails.into_iter().find_map(|at| tail(&steps, at, slot, zero)).or_else(in_register);
   found.map(|(site, tail, len)| {
      BuildExpiry {
         state: site.unwrap_or(func.start),
         tail,
         len,
      }
   })
}

/// The tail around the zero store at `steps[at]`: the zeroing of its register
/// right before it unless it stores the zero register, then nothing but
/// moving the slot into the return register until the return. With a branch
/// right before it and no other control flow ahead of that, the entry falls
/// through to it with the register zeroed, so the tail is written over the
/// branch, the site returned first.
fn tail(
   steps: &[Step],
   at: usize,
   slot: u8,
   zero: Option<u8>,
) -> Option<(Option<usize>, usize, usize)> {
   let straight = |head: &[Step]| {
      !head
         .iter()
         .any(|step| matches!(step.op, Op::Branch(_) | Op::Jump(_) | Op::Call(_) | Op::Ret))
   };
   let (site, start) = match (at.checked_sub(1).map(|before| steps[before].op), steps[at].op) {
      (_, Op::Store { value: Value::Imm(0), .. }) => (None, at),
      (_, Op::Store { value: Value::Reg(stored), .. }) if zero == Some(stored) => (None, at),
      (Some(Op::Imm { reg, value: 0 }), Op::Store { value: Value::Reg(stored), .. })
         if reg == stored =>
      {
         (None, at - 1)
      },
      // `expiry` only passes stores of a register holding zero.
      (Some(Op::Branch(_)), Op::Store { .. }) if straight(&steps[..at - 1]) => {
         (Some(steps[at - 1].at), at)
      },
      _ => return None,
   };
   let after = steps.get(at + 1..)?;
   let ret = after.iter().position(|step| step.op == Op::Ret)?;
   let moves_slot = after[..ret]
      .iter()
      .all(|step| matches!(step.op, Op::Move { dst: 0, src } if src == slot));
   if ret > 1 || !moves_slot {
      return None;
   }
   let end = after[ret].at + usize::from(after[ret].len);
   Some((site, steps[start].at, end - steps[start].at))
}
