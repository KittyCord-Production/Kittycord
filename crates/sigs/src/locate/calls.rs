//! The DM header's voice and video call buttons, which
//! `phoenix.ui.hide("dm.call")` leaves out.

use crate::{
   Found,
   index::{
      Index,
      Op,
      Value,
      flow,
   },
};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct CallButtons {
   /// `call_buttons(out, client: &Client, channel_id) -> out`, which answers
   /// both buttons as `Option<CallButton>` in its return slot.
   pub func:  usize,
   /// Where the video button sits in the return slot, the voice button at 0.
   pub video: usize,
}

/// The one function loading the `PrivateChannelCallButton` literal.
///
/// The header calls it, and since build 101557 one more view. Its no-button
/// path writes an all-ones first word at each button through a copy of the
/// return slot:
///
/// ```text
/// mov x19, x8; ...; mov x8, #-1; str x8, [x19]; str x8, [x19 + video]
/// ```
pub fn call_buttons(ix: &Index<'_>) -> Found<CallButtons> {
   let func = ix
      .literal(b"PrivateChannelCallButton")
      .one("call buttons")?;
   let callers = func.callers().len();
   if !(1..=2).contains(&callers) {
      return Err(format!("{func:?} has {callers} callers, not 1 or 2"));
   }
   let mut slot = 1_u32 << ix.isa.sret();
   let mut ones = 0_u32;
   let mut none = Vec::new();
   for step in func.steps() {
      if let Op::Store {
         value,
         base,
         offset,
         size: 8,
      } = step.op
         && slot & (1 << base) != 0
         && (value == Value::Imm(u64::MAX)
            || matches!(value, Value::Reg(reg) if ones & (1 << reg) != 0))
      {
         none.push(offset);
      }
      let copies = matches!(step.op, Op::Move { src, .. } if slot & (1 << src) != 0);
      let clobbered = if flow::calls(&step) {
         ix.isa.caller_saved() | step.writes
      } else {
         step.writes
      };
      slot &= !clobbered;
      ones &= !clobbered;
      match step.op {
         Op::Move { dst, .. } if copies => slot |= 1 << dst,
         Op::Imm {
            reg,
            value: u64::MAX,
         } => ones |= 1 << reg,
         _ => {},
      }
   }
   match none[..] {
      [0, video] if video > 0 => {
         Ok(CallButtons {
            func:  func.start,
            video: video.unsigned_abs(),
         })
      },
      _ => Err(format!("{func:?} answers no button at {none:x?}")),
   }
}
