//! Mana's `ScaleFade` motion wrapper on arm64: `into_any_element` and the
//! struct layout `mana_modal_layer` builds the modal's scale with.

use std::{
   collections::HashSet,
   ops::Range,
};

use phoenix_hook::arm64::Insn;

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
   layout,
   one,
};

const MODAL_SCALE: &[u8] = b"modal-scale";

/// Decoded layout of `mana_gpui::components::motion::effects::ScaleFade` and
/// its `ElementId` field.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ScaleFadeLayout {
   pub size:               usize,
   pub child:              usize,
   pub opacity_range:      usize,
   pub label_none:         usize,
   pub element_id:         usize,
   pub element_id_tag_off: usize,
   pub element_id_tag:     u8,
   pub element_id_key:     usize,
   pub element_id_str:     usize,
   pub progress:           usize,
   pub scale_from:         usize,
   pub origin:             usize,
   pub fade:               usize,
   /// The flag that makes the wrapper `size_full`. Only later modal layers
   /// set it.
   pub size_full:          Option<usize>,
}

/// Discord's `ScaleFade::into_any_element`, its `Location` static, and its
/// decoded struct layout.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ScaleFade {
   pub into_any:   usize,
   /// `None` where `into_any` takes no `Location` (Linux arm64).
   pub caller_loc: Option<usize>,
   pub layout:     ScaleFadeLayout,
}

/// What `mana_modal_layer` stores into its stack frame between loading
/// `"modal-scale"` and calling `into_any`, as raw `sp` offsets.
#[derive(Default)]
struct Frame {
   /// The `sret` slot of the last call, the child element.
   child_tmp:     Option<usize>,
   /// Where the `"modal-scale"` pointer is stored.
   ptr_slot:      Option<usize>,
   byte_imm:      Vec<(usize, u8)>,
   qwords:        Vec<(usize, Option<u64>)>,
   /// `(from, to)` for each 16-byte vector copy.
   vector_copies: Vec<(usize, usize)>,
   /// The `(0.0, 1.0)` range stored as one `d` register.
   opacity_range: Option<usize>,
   /// `(register, offset)` of each float stored into the `ScaleFade`.
   floats:        Vec<(usize, usize)>,
   /// The 4-byte zero stored into the `ScaleFade`.
   origin:        Option<usize>,
}

/// `ScaleFade::into_any_element` and the struct layout it takes.
///
/// `into_any` is the one callee of `mana_modal_layer` that loads the type
/// name. The layout is what `mana_modal_layer` writes into the struct it
/// passes, between the `"modal-scale"` load and that call.
pub fn scale_fade(ix: &Index<'_>) -> Found<ScaleFade> {
   let anchor = one("modal-scale", &ix.text(MODAL_SCALE))?;
   let parent = ix.loaders(anchor..anchor + 1).one("mana_modal_layer")?;
   let steps = parent.steps();

   let type_users = ix
      .text(b"mana_gpui::components::motion::effects::ScaleFade")
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .map(|func| func.start)
      .collect::<HashSet<_>>();
   let mut candidates = steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Call(target) if type_users.contains(&target) => Some(target),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   candidates.sort_unstable();
   candidates.dedup();
   let into_any = ix.func(one("scale_fade", &candidates)?)?;
   let size = size(&into_any)?;

   let (anchor_at, call_at) = steps
      .iter()
      .enumerate()
      .filter(|&(_, step)| step.op == Op::Call(into_any.start))
      .find_map(|(call_at, _)| {
         let anchor_at = (call_at.saturating_sub(48)..call_at)
            .rev()
            .find(|&at| paired(&steps[at]).is_some_and(|(_, addr)| addr == anchor))?;
         Some((anchor_at, call_at))
      })
      .ok_or("ScaleFade call after modal-scale not found")?;

   let before = &steps[call_at.saturating_sub(8)..call_at];
   let sp = frame_base(ix, &steps);
   let base = before
      .iter()
      .rev()
      .find_map(|step| {
         match step.op {
            Op::Offset {
               reg: 0,
               base,
               offset,
            } if base == sp => usize::try_from(offset).ok(),
            Op::Move { dst: 0, src } if src == sp => Some(0),
            _ => None,
         }
      })
      .ok_or("ScaleFade stack base (x0) not found")?;
   let caller_loc = before
      .iter()
      .rev()
      .find_map(|step| paired(step).and_then(|(reg, addr)| (reg == 1).then_some(addr)));
   if caller_loc.is_none() && reads_x1(&into_any.flat_steps()) {
      return Err("ScaleFade caller_loc (x1) not found".to_owned());
   }

   // `fcmp sN, #0.0` clamps `progress` for the modal scrim, either on its
   // register or on an `fcsel sN, sA, sB` choosing between it and another.
   let mut clamped = [false; 32];
   let mut selected = [0_u32; 32];
   for step in &steps[..call_at] {
      let Native::Arm64(Insn::Other(word)) = step.native else {
         continue;
      };
      let rn = ((word >> 5) & 0x1F) as usize;
      if word & 0xFFFF_FC1F == 0x1E20_2008 {
         clamped[rn] = true;
         for (reg, from) in clamped.iter_mut().enumerate() {
            *from |= selected[rn] & 1 << reg != 0;
         }
      } else if word & 0xFFE0_0C00 == 0x1E20_0C00 {
         let rm = (word >> 16) & 0x1F;
         selected[(word & 0x1F) as usize] = 1 << rn | 1 << rm;
      }
   }

   let fields = base..base + size;
   // Windows arm64 2.0.101557 sets the name's length 20 instructions ahead
   // of the load.
   let window = &steps[anchor_at.saturating_sub(24)..call_at];
   Ok(ScaleFade {
      into_any: into_any.start,
      caller_loc,
      layout: validate(frame(ix, window, sp, anchor, &fields).layout(&fields, &clamped)?)?,
   })
}

impl Frame {
   /// The `ScaleFade` fields at `fields` of the frame, and its `ElementId`'s.
   fn layout(&self, fields: &Range<usize>, clamped: &[bool; 32]) -> Found<ScaleFadeLayout> {
      let base = fields.start;
      let ptr_slot = self.ptr_slot.ok_or("modal-scale ptr slot not found")?;
      let ss_slot = ptr_slot
         .checked_sub(8)
         .ok_or("modal-scale SharedString slot underflow")?;
      if !self.byte_imm.contains(&(ss_slot, 0x18))
         || !self
            .qwords
            .contains(&(ptr_slot + 8, Some(MODAL_SCALE.len() as u64)))
      {
         return Err("modal-scale SharedString shape changed".to_owned());
      }
      let (id_tmp, element_id) = self
         .vector_copies
         .iter()
         .find_map(|&(src, dst)| {
            (src <= ss_slot && ss_slot < src + 32 && fields.contains(&dst))
               .then(|| (src, dst - base))
         })
         .ok_or("ScaleFade element_id copy not found")?;
      let id_fields = id_tmp..id_tmp + 0x28;
      let (element_id_tag_off, element_id_tag) = self
         .byte_imm
         .iter()
         .find_map(|&(slot, val)| {
            (id_fields.contains(&slot) && slot != ss_slot).then(|| (slot - id_tmp, val))
         })
         .ok_or("ScaleFade ElementId tag not found")?;
      let element_id_key = self
         .qwords
         .iter()
         .find_map(|&(slot, _)| {
            (id_fields.contains(&slot) && slot != ptr_slot && slot != ptr_slot + 8)
               .then(|| slot - id_tmp)
         })
         .ok_or("ScaleFade ElementId key slot not found")?;
      let child_tmp = self
         .child_tmp
         .ok_or("ScaleFade child sret slot not found")?;
      let child = self
         .vector_copies
         .iter()
         .find_map(|&(src, dst)| (src == child_tmp && fields.contains(&dst)).then(|| dst - base))
         .ok_or("ScaleFade child copy not found")?;
      let byte_field = |value: u8| {
         self
            .byte_imm
            .iter()
            .find_map(|&(dst, val)| (val == value && fields.contains(&dst)).then(|| dst - base))
      };
      let &[(r0, o0), (r1, o1)] = self.floats.as_slice() else {
         return Err(format!(
            "ScaleFade expected 2 float stores, got {}",
            self.floats.len()
         ));
      };
      let (progress, scale_from) = match (clamped[r0], clamped[r1]) {
         (true, false) => (o0, o1),
         (false, true) => (o1, o0),
         _ => return Err("ScaleFade progress/scale_from ambiguous".to_owned()),
      };
      // A halfword store can set `size_full` with the fade flag, which sits
      // after it.
      let mut flags = self
         .byte_imm
         .iter()
         .rev()
         .filter(|&&(dst, val)| val == 1 && fields.contains(&dst))
         .map(|&(dst, _)| dst - base);
      let fade = flags.next().ok_or("ScaleFade fade flag not found")?;
      Ok(ScaleFadeLayout {
         size: fields.len(),
         child,
         opacity_range: self
            .opacity_range
            .ok_or("ScaleFade opacity_range not found")?,
         label_none: byte_field(0xFF).ok_or("ScaleFade label_none not found")?,
         element_id,
         element_id_tag_off,
         element_id_tag,
         element_id_key,
         element_id_str: ss_slot - id_tmp,
         progress,
         scale_from,
         origin: self.origin.ok_or("ScaleFade origin not found")?,
         fade,
         size_full: flags.next(),
      })
   }
}

/// `(register, address)` of an `adrp`/`add` pair's `add`.
const fn paired(step: &Step) -> Option<(Reg, usize)> {
   match (step.op, step.native) {
      (Op::Addr { reg, target }, Native::Arm64(Insn::AddImm { .. })) => Some((reg, target)),
      _ => None,
   }
}

/// The register `mana_modal_layer` addresses its frame from: `sp`, or the
/// base pointer `x19` its prologue copies `sp` into on PE arm64.
fn frame_base(ix: &Index<'_>, steps: &[Step]) -> Reg {
   const BASE_POINTER: Reg = 19;
   const PROLOGUE: usize = 24;
   let sp = ix.isa.sp();
   let copied = steps
      .iter()
      .take(PROLOGUE)
      .any(|step| matches!(step.op, Op::Move { dst: BASE_POINTER, src } if src == sp));
   if copied { BASE_POINTER } else { sp }
}

/// `ScaleFade`'s byte size: the end of the furthest `[x0 + offset]` load in
/// `into_any`, or else its `memcpy` length (`mov w2, #size; bl`).
fn size(into_any: &Func<'_>) -> Found<usize> {
   let steps = into_any.steps();
   let mut end = 0;
   for step in &steps {
      match step.native {
         Native::Arm64(Insn::Load {
            rn: 0,
            offset,
            size,
            ..
         }) => end = end.max(offset + size),
         // `ldp qA, qB, [x0, #imm7 * 16]`.
         Native::Arm64(Insn::Other(word)) if word & 0xFFC0_03E0 == 0xAD40_0000 => {
            let imm7 = ((word >> 15) & 0x7F) as usize;
            if imm7 & 0x40 == 0 {
               end = end.max(imm7 * 16 + 32);
            }
         },
         // `ldr q, [x0, #imm12 * 16]`.
         Native::Arm64(Insn::Other(word)) if word & 0xFFC0_03E0 == 0x3DC0_0000 => {
            end = end.max(((word >> 10) & 0xFFF) as usize * 16 + 16);
         },
         _ => {},
      }
   }
   if end == 0 {
      end = steps
         .windows(2)
         .find_map(|pair| {
            match (pair[0].native, pair[1].op) {
               (
                  Native::Arm64(Insn::MovZ {
                     rd: 2,
                     imm,
                     wide: false,
                  }),
                  Op::Call(_),
               ) => usize::try_from(imm).ok(),
               _ => None,
            }
         })
         .unwrap_or(0);
   }
   if end == 0 {
      return Err("ScaleFade size not found in into_any".to_owned());
   }
   Ok(end)
}

/// Whether straight-line `steps` read `x1` as an argument before anything
/// overwrites it.
fn reads_x1(steps: &[Step]) -> bool {
   const X1: Reg = 1;
   steps
      .iter()
      .take_while(|step| step.writes & 1 << X1 == 0 && !flow::calls(step))
      .any(|step| {
         match step.op {
            Op::Move { src: reg, .. }
            | Op::Offset { base: reg, .. }
            | Op::Load { base: reg, .. }
            | Op::LoadPair { base: reg, .. } => reg == X1,
            Op::Store {
               value: Value::Reg(value),
               base,
               ..
            } => value == X1 || base == X1,
            Op::StorePair {
               values: [first, second],
               base,
               ..
            } => first == X1 || second == X1 || base == X1,
            _ => false,
         }
      })
}

/// The bytes halfword stores set in the frame, through `sp` or a register
/// pointing into the frame, as flag bytes side by side can be set at once.
fn halfword_flags(ix: &Index<'_>, window: &[Step], sp: Reg) -> Vec<(usize, u8)> {
   let mut bytes = Vec::new();
   let mut from_frame = [None::<isize>; 32];
   from_frame[usize::from(sp)] = Some(0);
   flow::walk(ix.isa, window, |_, step, regs| {
      if let Op::Store {
         value: Value::Reg(value),
         base,
         offset,
         size: 2,
      } = step.op
         && let Val::Imm(held) = regs[usize::from(value)]
         && let Some(at) = from_frame[usize::from(base)]
         && let Ok(at) = usize::try_from(at + offset)
      {
         bytes.extend((at..).zip(held.to_le_bytes()[..2].iter().copied()));
      }
      match step.op {
         Op::Offset { reg, base, offset } if base == sp => {
            from_frame[usize::from(reg)] = Some(offset);
         },
         _ => {
            for (reg, slot) in from_frame.iter_mut().enumerate() {
               if reg != usize::from(sp) && step.writes & 1 << reg != 0 {
                  *slot = None;
               }
            }
         },
      }
   });
   bytes
}

/// Reads [`Frame`] off `window`, whose `sp` holds still.
fn frame(ix: &Index<'_>, window: &[Step], sp: Reg, anchor: usize, fields: &Range<usize>) -> Frame {
   let zero = ix.isa.zero();
   // Where `x8` points into the frame when the walk can't tell, from `sp`
   // being a base register.
   let mut sret = None;
   let base = |offset: usize| fields.contains(&offset).then(|| offset - fields.start);
   let mut frame = Frame::default();
   // The stack slot each `q` register was loaded from.
   let mut vectors = [None::<usize>; 32];
   // The `d` registers holding the `(0.0, 1.0)` range.
   let mut ranges = [false; 32];
   frame.byte_imm = halfword_flags(ix, window, sp);
   flow::walk(ix.isa, window, |_, step, regs| {
      match step.op {
         Op::Store {
            value: Value::Reg(value),
            base: to,
            offset,
            size,
         } if to == sp => {
            let Ok(offset) = usize::try_from(offset) else {
               return;
            };
            let held = match regs[usize::from(value)] {
               Val::Imm(held) => Some(held),
               _ => None,
            };
            match size {
               1 => {
                  let byte = held.and_then(|held| u8::try_from(held).ok());
                  frame.byte_imm.extend(byte.map(|byte| (offset, byte)));
               },
               4 if Some(value) == zero => frame.origin = base(offset).or(frame.origin),
               8 => {
                  if regs[usize::from(value)] == Val::Addr(anchor) {
                     frame.ptr_slot = Some(offset);
                  }
                  // The `(0.0, 1.0)` range as one `mov` of its bits.
                  if held == Some(u64::from(1.0f32.to_bits()) << 32) {
                     frame.opacity_range = base(offset).or(frame.opacity_range);
                  }
                  frame.qwords.push((offset, held));
               },
               _ => {},
            }
         },
         Op::Call(_) => {
            let slot = match regs[8] {
               Val::Stack(slot) => usize::try_from(slot).ok(),
               _ => sret,
            };
            frame.child_tmp = slot.or(frame.child_tmp);
         },
         _ => {},
      }
      sret = match step.op {
         Op::Move { dst: 8, src } if src == sp => Some(0),
         Op::Offset {
            reg: 8,
            base,
            offset,
         } if base == sp => usize::try_from(offset).ok(),
         _ if step.writes & 1 << 8 != 0 => None,
         _ => sret,
      };
      let Native::Arm64(Insn::Other(word)) = step.native else {
         return;
      };
      let rt = (word & 0x1F) as usize;
      let from_sp = (word >> 5) & 0x1F == u32::from(sp);
      let imm12 = ((word >> 10) & 0xFFF) as usize;
      match word & 0xFFC0_0000 {
         // `ldr q, [sp, #imm12 * 16]`.
         0x3DC0_0000 if from_sp => vectors[rt] = Some(imm12 * 16),
         // `stp qA, qB, [sp, #imm7 * 16]`.
         0xAD00_0000 if from_sp => {
            let imm7 = ((word >> 15) & 0x7F) as usize;
            if imm7 & 0x40 == 0
               && let Some(src) = vectors[rt]
            {
               frame.vector_copies.push((src, imm7 * 16));
            }
         },
         // `str q, [sp, #imm12 * 16]`.
         0x3D80_0000 if from_sp => {
            frame
               .vector_copies
               .extend(vectors[rt].map(|src| (src, imm12 * 16)));
         },
         // `ldr d, [xN, #imm12 * 8]`.
         0xFD40_0000 => {
            let Val::Addr(page) = regs[((word >> 5) & 0x1F) as usize] else {
               ranges[rt] = false;
               return;
            };
            ranges[rt] = ix
               .image
               .read(page.wrapping_add(imm12 * 8), 8)
               .is_some_and(|bytes| {
                  bytes.as_chunks::<4>().0 == [0.0f32.to_le_bytes(), 1.0f32.to_le_bytes()]
               });
         },
         // `str d, [sp, #imm12 * 8]`.
         0xFD00_0000 if from_sp && ranges[rt] => {
            frame.opacity_range = base(imm12 * 8).or(frame.opacity_range);
         },
         // `str s, [sp, #imm12 * 4]`.
         0xBD00_0000 if from_sp => frame.floats.extend(base(imm12 * 4).map(|at| (rt, at))),
         _ => {},
      }
   });
   frame
}

fn validate(layout: ScaleFadeLayout) -> Found<ScaleFadeLayout> {
   const ELEMENT_ID_SIZE: usize = 0x28;
   if !(0x40..=layout::SCALE_FADE_CAP).contains(&layout.size) {
      return Err(format!("ScaleFade size {:#x} out of bounds", layout.size));
   }
   let check_spans = |what: &str, cap: usize, spans: &[(usize, usize)]| -> Found<()> {
      for (i, &(off, len)) in spans.iter().enumerate() {
         let end = off
            .checked_add(len)
            .filter(|&end| end <= cap)
            .ok_or_else(|| format!("{what} field +{off:#x}..+{len:#x} exceeds {cap:#x}"))?;
         for &(other_off, other_len) in &spans[i + 1..] {
            let other_end = other_off.saturating_add(other_len);
            if off < other_end && other_off < end {
               return Err(format!(
                  "{what} fields +{off:#x} and +{other_off:#x} overlap"
               ));
            }
         }
      }
      Ok(())
   };
   check_spans("ElementId", ELEMENT_ID_SIZE, &[
      (layout.element_id_tag_off, 1),
      (layout.element_id_key, 8),
      (layout.element_id_str, 24),
   ])?;
   let mut spans = vec![
      (layout.child, layout::ANY_ELEMENT),
      (layout.opacity_range, 8),
      (layout.label_none, 1),
      (layout.element_id, ELEMENT_ID_SIZE),
      (layout.progress, 4),
      (layout.scale_from, 4),
      (layout.origin, 4),
      (layout.fade, 1),
   ];
   spans.extend(layout.size_full.map(|at| (at, 1)));
   check_spans("ScaleFade", layout.size, &spans)?;
   Ok(layout)
}
