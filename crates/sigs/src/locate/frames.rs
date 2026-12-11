//! What keeps GPUI presenting every display refresh, for libraries that draw
//! under its frames and animate: Phoenix's damage switch and
//! `gpui::Window::present` with its `needs_present` cell.

use serde::{
   Deserialize,
   Serialize,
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
   locate::mana_theme::scene_draw,
   one,
};

/// Where GPUI decides whether a window draws again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowFrames {
   /// The byte holding Phoenix's `DISCORD_GPUI_DAMAGE` setting (see
   /// [`damage_switch`]).
   pub damage_switch: usize,
   /// `gpui::Window::present(&self)`, which hands the window's last scene to
   /// the renderer again without laying anything out.
   pub present:       usize,
   /// Byte offset in `Window` of the `Rc<Cell<bool>>` that `present` clears.
   /// GPUI presents again on its next frame request while it is set.
   pub needs_present: usize,
}

/// rax, rcx, rdx and r8 to r11, which a Win64 call may change.
const WIN64_VOLATILE: u32 = 0b1111_0000_0111;
/// The same plus rsi and rdi for System V.
const SYSV_VOLATILE: u32 = 0b1111_1100_0111;
const RCX: Reg = 1;
const RDX: Reg = 2;
const RSI: Reg = 6;
const RDI: Reg = 7;
/// Where an `Rc`'s value starts, after its strong and weak counts.
const RC_VALUE: isize = 16;

/// Locates [`WindowFrames`], on x86-64 Windows and Linux.
pub fn window_frames(ix: &Index<'_>) -> Found<WindowFrames> {
   let Isa::X86_64 { win64 } = ix.isa else {
      return Err("window frames are located on x86-64 only".to_owned());
   };
   if ix.image.format == phoenix_hook::image::Format::MachO {
      return Err("window frames are located on Windows and Linux only".to_owned());
   }
   let draw = ix.func(scene_draw(ix)?.draw)?;
   let (present, needs_present) = window_present(ix, &draw, CallConv::of(win64))?;
   Ok(WindowFrames {
      damage_switch: damage_switch(ix)?,
      present,
      needs_present,
   })
}

/// The registers `Window::present` gets `self` and passes a field in, and
/// those a call may change.
#[derive(Clone, Copy)]
struct CallConv {
   this:     Reg,
   second:   Reg,
   volatile: u32,
}

impl CallConv {
   const fn of(win64: bool) -> Self {
      if win64 {
         Self {
            this:     RCX,
            second:   RDX,
            volatile: WIN64_VOLATILE,
         }
      } else {
         Self {
            this:     RDI,
            second:   RSI,
            volatile: SYSV_VOLATILE,
         }
      }
   }
}

/// The byte where Phoenix keeps its `DISCORD_GPUI_DAMAGE` variable once read:
/// 0 until then, 1 for `off`, 2 for on and 3 for `verify`. With damage
/// tracking on, GPUI redraws only what changed and skips frames where nothing
/// did; `off` redraws every frame in full. The function reading the variable
/// loads that byte and no other global, and touches it only as a byte.
fn damage_switch(ix: &Index<'_>) -> Found<usize> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
   };

   let reader = ix
      .literal(b"DISCORD_GPUI_DAMAGE")
      .one("damage switch reader")?;
   let steps = reader.steps();
   let mut globals = steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Global {
               target,
               store: false,
            } => Some(target),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   globals.sort_unstable();
   globals.dedup();
   let switch = one("damage switch", &globals)?;
   // The draw hook writes it as a `u8`.
   let byte = |step: &Step| {
      ix.image
         .read(step.at, usize::from(step.len))
         .is_some_and(|code| {
            let access = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
            access.memory_size().size() == 1
         })
   };
   let wide = steps
      .iter()
      .any(|step| matches!(step.op, Op::Global { target, .. } if target == switch) && !byte(step));
   if wide {
      return Err(format!(
         "the damage switch at {switch:#x} isn't accessed as a byte"
      ));
   }
   Ok(switch)
}

/// `Window::present` reaches the renderer `draw` through `dyn PlatformWindow`:
/// the window's `draw` method calls the function that calls `draw` on
/// Windows, and a few more on Linux, where the X11 and Wayland windows go
/// through Discord's own renderer layers first. `present` is the function
/// that loads that method from a vtable, with the scene in the second
/// argument, and then clears a `Cell<bool>` behind a field of the window,
/// which is `needs_present`.
fn window_present(ix: &Index<'_>, draw: &Func<'_>, conv: CallConv) -> Found<(usize, usize)> {
   /// How far above `draw` the window's method may be.
   const LEVELS: usize = 4;
   let mut up = Vec::new();
   let mut level = draw.callers();
   for _ in 0..LEVELS {
      up.extend(level.iter().map(|func| func.start));
      level = level.callers();
   }
   let slots = vtable_slots(ix, up);
   if slots.is_empty() {
      return Err("no vtable holds a method that reaches the renderer draw".to_owned());
   }
   one("Window::present", &presents(ix, &slots, conv))
}

/// The offsets in their vtables of the methods starting at `starts`.
fn vtable_slots(ix: &Index<'_>, starts: impl IntoIterator<Item = usize>) -> Vec<isize> {
   let mut slots = starts
      .into_iter()
      .flat_map(|start| ix.image.pointers_to(start))
      .filter_map(|slot| vtable_offset(ix, slot))
      .collect::<Vec<_>>();
   slots.sort_unstable();
   slots.dedup();
   slots
}

/// The vtable offset `step` reads a method from: a load the call then goes
/// through, as on Windows, or `call [reg + slot]` itself, as on Linux.
fn slot_call(ix: &Index<'_>, step: &Step) -> Option<isize> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      FlowControl,
      OpKind,
      Register,
   };

   if let Some(slot) = loaded_slot(step) {
      return Some(slot);
   }
   if step.op != Op::Other || !flow::calls(step) {
      return None;
   }
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let call = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
   let through_field = call.flow_control() == FlowControl::IndirectCall
      && call.op0_kind() == OpKind::Memory
      && call.memory_base() != Register::None
      && call.memory_base() != Register::RIP
      && call.memory_index() == Register::None;
   if !through_field {
      return None;
   }
   isize::try_from(call.memory_displacement64().cast_signed()).ok()
}

/// The offset of an 8-byte load, the vtable slot when a call follows.
const fn loaded_slot(step: &Step) -> Option<isize> {
   match step.op {
      Op::Load {
         offset, size: 8, ..
      } => Some(offset),
      _ => None,
   }
}

/// Functions that call a `slots` method with a field of `self` and then
/// clear an `Rc<Cell<bool>>` field, with that field's offset.
fn presents(ix: &Index<'_>, slots: &[isize], conv: CallConv) -> Vec<(usize, usize)> {
   // Build 2498 clears `needs_present` about 80 steps in.
   const HEAD: usize = 128;
   let shaped = |head: &[Step]| {
      head
         .iter()
         .any(|step| slot_call(ix, step).is_some_and(|slot| slots.contains(&slot)))
         && head.iter().any(|step| {
            matches!(step.op, Op::Store {
               value: Value::Imm(0),
               offset: RC_VALUE,
               size: 1,
               ..
            })
         })
   };
   let mut found = ix
      .heads(HEAD, shaped)
      .iter()
      .filter_map(|func| {
         let needs_present = cleared_cell(&func.steps(), slots, conv, |step| slot_call(ix, step))?;
         Some((func.start, needs_present))
      })
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   found
}

/// The field of `self` holding the `Rc<Cell<bool>>` that `steps` set to
/// false after calling a `slots` method with a field of `self` still in its
/// second argument. The call goes through the slot itself or through the
/// register the slot was loaded into.
fn cleared_cell(
   steps: &[Step],
   slots: &[isize],
   conv: CallConv,
   slot_of: impl Fn(&Step) -> Option<isize>,
) -> Option<usize> {
   let mut holders = 1u32 << conv.this;
   let mut argument = false;
   // The register holding a `slots` method, until it is written.
   let mut method = None::<Reg>;
   let mut called = false;
   // The field of `self` each register was loaded from.
   let mut fields = [None::<isize>; 16];
   for step in steps {
      let held = |reg: Reg| holders & 1 << reg != 0;
      let calls = flow::calls(step);
      let slot = slot_of(step).is_some_and(|slot| slots.contains(&slot));
      called |= calls && argument && (slot || method.is_some());
      let method_in = match step.op {
         Op::Load { reg, .. } if slot => Some(reg),
         _ => None,
      };
      let mut passes = false;
      let mut loaded = None;
      match step.op {
         Op::Offset { reg, base, .. } if reg == conv.second && held(base) => passes = true,
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } if called && held(base) => loaded = Some((reg, offset)),
         Op::Store {
            value: Value::Imm(0),
            base,
            offset: RC_VALUE,
            size: 1,
         } if called => {
            if let Some(field) = fields.get(usize::from(base)).copied().flatten() {
               return usize::try_from(field).ok();
            }
         },
         _ => {},
      }
      let clobbered = step.writes | if calls { conv.volatile } else { 0 };
      for (reg, field) in fields.iter_mut().enumerate() {
         if clobbered & 1 << reg != 0 {
            *field = None;
         }
      }
      argument = passes || (argument && clobbered & 1 << conv.second == 0);
      if method.is_some_and(|reg| clobbered & 1 << reg != 0) {
         method = None;
      }
      method = method_in.or(method);
      if let Some((reg, offset)) = loaded
         && let Some(field) = fields.get_mut(usize::from(reg))
      {
         *field = Some(offset);
      }
      let mut next = holders & !clobbered;
      if let Op::Move { dst, src } = step.op
         && held(src)
      {
         next |= 1 << dst;
      }
      holders = next;
   }
   None
}

/// Offset of `slot` in the Rust vtable holding it: the distance to its
/// `[drop, size, align]` header. Between the two sit methods, nulls for those
/// a trait object can't call and the vtables of supertraits, none of which is
/// an alignment. So going back from `slot`, the first word that could be one
/// ends the only possible header, and a word that is neither means `slot`
/// isn't in a vtable.
fn vtable_offset(ix: &Index<'_>, slot: usize) -> Option<isize> {
   const WORDS: usize = 256;
   let image = &ix.image;
   let entry =
      |word: usize| word == 0 || image.segments.iter().any(|segment| segment.contains(word));
   let mut start = None;
   for back in 1..WORDS {
      let word = image.read_usize(slot.checked_sub(back * 8)?)?;
      if word.is_power_of_two() && word <= 64 {
         start = slot.checked_sub((back + 2) * 8);
         break;
      }
      if !entry(word) {
         return None;
      }
   }
   let start = start?;
   let size = image.read_usize(start + 8)?;
   let header = size < 1 << 20
      && image
         .read_usize(start)
         .is_some_and(|drop| image.is_code(drop));
   header.then(|| isize::try_from(slot - start).ok()).flatten()
}

#[cfg(test)]
mod tests {
   use super::*;
   use crate::index::Native;

   const RAX: Reg = 0;
   const RBX: Reg = 3;
   const R8: Reg = 8;

   const fn step(op: Op, writes: u32) -> Step {
      Step {
         at: 0,
         len: 1,
         op,
         writeback: None,
         writes,
         native: Native::X86(iced_x86::Mnemonic::Nop),
      }
   }

   const fn load(reg: Reg, base: Reg, offset: isize) -> Step {
      step(
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         },
         1 << reg,
      )
   }

   const fn call() -> Step {
      Step {
         native: Native::X86(iced_x86::Mnemonic::Call),
         ..step(Op::Other, 1 << RAX)
      }
   }
   const PRESENT_SLOT: isize = 0x28;

   fn present_steps() -> Vec<Step> {
      vec![
         step(Op::Move { dst: RBX, src: RCX }, 1 << RBX),
         step(
            Op::Offset {
               reg:    RDX,
               base:   RBX,
               offset: 0x100,
            },
            1 << RDX,
         ),
         load(RAX, R8, PRESENT_SLOT),
         call(),
         load(RSI, RBX, 0x2F0),
         step(
            Op::Store {
               value:  Value::Imm(0),
               base:   RSI,
               offset: RC_VALUE,
               size:   1,
            },
            0,
         ),
      ]
   }

   #[test]
   fn finds_the_cell_present_clears_after_drawing() {
      let win64 = CallConv::of(true);
      let steps = present_steps();
      assert_eq!(
         cleared_cell(&steps, &[PRESENT_SLOT], win64, loaded_slot),
         Some(0x2F0)
      );
      assert_eq!(
         cleared_cell(&steps, &[PRESENT_SLOT + 8], win64, loaded_slot),
         None
      );
   }

   #[test]
   fn present_calls_the_method_with_the_argument_still_in_place() {
      let win64 = CallConv::of(true);
      let mut uncalled = present_steps();
      uncalled.remove(3);
      assert_eq!(
         cleared_cell(&uncalled, &[PRESENT_SLOT], win64, loaded_slot),
         None
      );
      let mut overwritten = present_steps();
      overwritten.insert(3, load(RDX, R8, 0));
      assert_eq!(
         cleared_cell(&overwritten, &[PRESENT_SLOT], win64, loaded_slot),
         None
      );
   }
}
