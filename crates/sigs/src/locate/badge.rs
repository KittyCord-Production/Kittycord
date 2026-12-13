//! The taskbar badge apply, which keeps the unread count even with "Enable
//! Unread Message Badge" off.
//!
//! `discord-desktop-platform`'s badge apply builds the badge state from the
//! unread count and then folds the setting in as
//!
//! ```text
//! state = None;
//! if setting { state = badge; }
//! if badge != Dot { state = badge; }
//! ```
//!
//! so the setting only drops the unread dot, and a count still lands on the
//! app icon. The second test overrides the first for every state but the dot:
//! x86-64 has `cmp badge, 1; cmovne state, badge` after the `cmovne` the
//! setting chose. Turning that `cmovne` into one that never moves restores the
//! setting for counts too, both when the apply draws the badge and when it
//! clears it. arm64 folds both tests into one flag that a `csel` zeroes the
//! state by, and the flag is made the setting's alone (see [`arm64`]).
//!
//! On x86-64 the apply is the function that logs `app badge` for the trace
//! target, or a helper it calls.

use iced_x86::{
   Decoder,
   DecoderOptions,
   OpKind,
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
      op::{Cond, LogicOp},
   },
   locate::CodePatch,
};

/// The instruction that re-applies the count after the setting dropped it.
pub fn unread_badge(ix: &Index<'_>) -> Found<CodePatch> {
   match ix.isa {
      Isa::X86_64 { .. } => x86(ix),
      Isa::Aarch64 => arm64(ix),
      Isa::Thumb2 => Err("no badge apply on arm32".to_owned()),
   }
}

/// The instruction after `cmp badge, #1` that keeps every badge but the dot,
/// made to leave the setting alone in charge. 100825 has `csinc t, setting,
/// wzr, eq; cmp t, #0` (`t` is 1 for any other badge), made `mov t, setting`.
/// 101321 has `cset t, ne; orr u, t, setting; tst u, #1`, made `mov t, wzr`.
/// Both end in `csel _, badge, wzr, ne`, and some builds put unrelated
/// instructions between the steps.
fn arm64(ix: &Index<'_>) -> Found<CodePatch> {
   let mut found = Vec::new();
   for start in applies(ix) {
      if let Ok(func) = ix.func(start) {
         let steps = func.steps();
         found.extend((0..steps.len()).filter_map(|at| override_select(&steps[at..])));
      }
   }
   let (at, mov) = crate::one("the badge apply's count override", &found)?;
   CodePatch::at(ix, at, &mov.to_le_bytes())
}

fn override_select(steps: &[Step]) -> Option<(usize, u32)> {
   const ZR: Reg = 31;
   let Native::Arm64(Insn::CmpImm {
      rn: state,
      imm: 1,
      wide: false,
   }) = steps.first()?.native
   else {
      return None;
   };
   let mut rest = steps.iter().skip(1);
   let (fold, kept, setting) = rest.by_ref().take(2).find_map(|step| {
      let Op::Select {
         dst,
         cond: Cond::Eq,
         if_true,
         if_false: ZR,
         increment: true,
         size: 4,
      } = step.op else {
         return None;
      };

      Some((step.at, dst, if_true))
   })?;

   if setting == ZR {
      let folded = rest.by_ref().take(4).find_map(|step| {
         if let Op::Logic { op: LogicOp::Or, dst, lhs, src: Value::Reg(rhs), size: 4 } = step.op
            && (lhs == kept || rhs == kept)
         {
            return Some(dst);
         }
         None
      })?;

      let test = Op::Test { lhs: folded, rhs: Value::Imm(1), size: 4 };
      rest.by_ref().take(3).find(|step| step.op == test)?;
   } else {
      rest.by_ref().take(4).find(|step| {
         matches!(step.native, Native::Arm64(Insn::CmpImm { rn, imm: 0, wide: false }) if rn == kept)
      })?;
   }

   rest.take(3).find(|step| {
      matches!(step.op, Op::Select {
         cond: Cond::Ne, if_true, if_false: ZR, increment: false, size: 4, ..
      } if if_true == state)
   })?;

   let mov = 0x2A00_03E0 | u32::from(setting) << 16 | u32::from(kept);
   Some((fold, mov))
}

fn applies(ix: &Index<'_>) -> Vec<usize> {
   // Linux keeps `app badge` unterminated and beside a longer message that
   // starts the same, and from 101321 it folds the setting in a helper the
   // apply calls, so every user of the literal and their callees are searched.
   let users = ix.literal(b"app badge");
   let mut starts = users.iter().map(|apply| apply.start).collect::<Vec<_>>();
   starts.extend(users.iter().flat_map(Func::calls));
   starts.sort_unstable();
   starts.dedup();
   starts
}

/// The condition byte of the `cmovne` that re-applies the count after the
/// setting dropped it.
fn x86(ix: &Index<'_>) -> Found<CodePatch> {
   let found = applies(ix)
      .into_iter()
      .filter_map(|start| ix.func(start).ok())
      .flat_map(|func| {
         func
            .steps()
            .windows(3)
            .filter_map(|window| override_cmov(ix, window))
            .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
   let at = crate::one("the badge apply's count override", &found)?;
   // The override becomes a `cmovo`, which after `cmp state, 1` needs the most
   // negative state and no badge state is that, so the state stays as the
   // setting's own `cmovne` left it. An x86 [`CodePatch`] is one byte, and the
   // condition is one.
   CodePatch::at(ix, at, &[0x40])
}

/// Where `window` holds `cmovne A, B; cmp B, 1; cmovne A, B`, the condition
/// byte of the second `cmovne`, which overrides the state the setting chose.
fn override_cmov(ix: &Index<'_>, window: &[Step]) -> Option<usize> {
   let [first, compare, second] = window else {
      return None;
   };
   // Between registers the `cmovne` is `0F 45` and a ModRM byte, after a REX
   // prefix for the high registers, so the condition byte is the second last.
   let Op::Select {
      cond: Cond::Ne,
      if_true: reg,
      increment: false,
      size: 4,
      ..
   } = first.op else {
      return None;
   };

   if first.op != second.op || compare.op != (Op::Cmp { reg, value: 1 })
      || !(3..=4).contains(&second.len)
   {
      return None;
   }

   let code = ix.image.read(compare.at, usize::from(compare.len))?;
   let cmp = Decoder::new(64, code, DecoderOptions::NONE).decode();
   let at = second.at + usize::from(second.len) - 2;
   (cmp.op1_kind() == OpKind::Immediate8to32 && ix.image.read(at, 1)? == [0x45]).then_some(at)
}
