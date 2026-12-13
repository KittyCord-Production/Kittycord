//! What opens an avatar in the media viewer, for
//! `phoenix.ui.unlockAvatarViewer`.
//!
//! libdiscord's `avatar_viewer` op, in `ops/media_viewer.rs`, builds a
//! `ViewerStart` holding one `ViewerItem` named `avatar`, with
//! `can_copy_image` and `can_save` off and `hide_media_options` on, where an
//! attachment has them the other way. The runtime hooks the function building
//! it and turns them around once it returns. Where the three flags and the
//! items sit is read from the builder's own stores: the start's flags go in as
//! one 2-byte `0x100`, and the item's run as a 4-byte `1` whose next two bytes
//! are the copy and save flags. Builds that still serialize the two types
//! (before 2.0.101321) name each field with its address, which must agree.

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
};

/// The libdiscord file the `avatar_viewer` op panics in.
const OPS: &str = "ops/media_viewer.rs";
/// The avatar item's file name. Windows writes it as a 4-byte and a 2-byte
/// immediate, Linux and macOS copy it from a string literal.
const AVATAR: &[u8] = b"avatar";
const AVAT: u64 = 0x7461_7661;
const AR: u64 = 0x7261;
/// A field only `ViewerItem` names, and one only `ViewerStart` does.
const ITEM_FIELD: &[u8] = b"can_copy_image";
const START_FIELD: &[u8] = b"has_gallery";

/// The function building the avatar's `ViewerStart` and where its flags sit.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct AvatarViewer {
   /// `fn(out: &mut ViewerStart, url, len, animated, options) -> out`.
   pub build:        usize,
   /// Where `ViewerStart` keeps the pointer to its items.
   pub items:        isize,
   /// `ViewerStart::hide_media_options`.
   pub hide_options: isize,
   /// `ViewerItem::can_copy_image`.
   pub copy:         isize,
   /// `ViewerItem::can_save`.
   pub save:         isize,
}

pub fn avatar_viewer(ix: &Index<'_>) -> Found<AvatarViewer> {
   let build = build(ix)?;
   let steps = build.flat_steps();
   let (hide_options, copy) = flags(ix, &steps)?;
   let save = copy + 1;
   // Builds that serialize the types name the fields, which the stores must
   // match.
   if let Ok([named_copy, named_save]) = fields(ix, ITEM_FIELD, [ITEM_FIELD, b"can_save"]) {
      let [named_hide] = fields(ix, START_FIELD, [b"hide_media_options"])?;
      if [named_copy, named_save, named_hide] != [copy, save, hide_options] {
         return Err(format!(
            "the builder's stores put copy, save and hide options at +{copy:#x}, +{save:#x} and \
             +{hide_options:#x}, the types' Serialize at +{named_copy:#x}, +{named_save:#x} and \
             +{named_hide:#x}"
         ));
      }
   }
   let items = items(ix, &steps, hide_options)?;
   crate::locate::entry_hookable(ix, build.start)?;
   Ok(AvatarViewer {
      build: build.start,
      items,
      hide_options,
      copy,
      save,
   })
}

const RSI: Reg = 6;

/// `ViewerStart::hide_media_options` and `ViewerItem::can_copy_image` from the
/// builder's stores. The start's flags are one 2-byte store of `0x100`, the
/// option flag its second byte. The item is built on the stack and copied to
/// the heap by a call taking its address second or by `rep movs`, and its flags
/// are one 4-byte store of `1` there, copying and saving its second and third
/// bytes.
fn flags(ix: &Index<'_>, steps: &[Step]) -> Found<(isize, isize)> {
   let Some(source) = ix.isa.arg(1) else {
      return Err("no argument registers".to_owned());
   };
   let mut starts = Vec::new();
   let mut runs = Vec::new();
   let mut copies = Vec::new();
   flow::walk(ix.isa, steps, |_, step, regs| {
      // x86 copies it inline with `rep movsb`, from `rsi`.
      let from = match step.native {
         Native::X86(iced_x86::Mnemonic::Movsb | iced_x86::Mnemonic::Movsq) => Some(RSI),
         _ if flow::calls(step) => Some(source),
         _ => None,
      };
      if let Some(from) = from
         && let Val::Stack(at) = regs[usize::from(from)]
      {
         copies.push(at);
      }
      let Op::Store {
         value,
         base,
         offset,
         size,
      } = step.op
      else {
         return;
      };
      match (flow::imm_of(value, regs), size) {
         (Some(0x100), 2) => starts.push(offset + 1),
         (Some(1), 4) => {
            if let Val::Stack(at) = regs[usize::from(base)] {
               runs.push(at + offset);
            }
         },
         _ => {},
      }
   });
   let [hide_options] = starts[..] else {
      return Err(format!(
         "{} stores of the start's flags, not 1",
         starts.len()
      ));
   };
   let [run] = runs[..] else {
      return Err(format!("{} stores of the item's flags, not 1", runs.len()));
   };
   // The item is the closest copy below its flags.
   let Some(item) = copies.into_iter().filter(|&at| at <= run).max() else {
      return Err("no call copies the item".to_owned());
   };
   Ok((hide_options, run - item + 1))
}

/// The one function the `avatar_viewer` op calls that names its item
/// `avatar`, which only that op calls.
fn build<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   let ops = ix.source(OPS);
   let mut found = Vec::<Func<'ix>>::new();
   for op in ops.iter() {
      for callee in op.calls() {
         if found.iter().any(|func| func.start == callee) {
            continue;
         }
         if let Some(func) = ix.function(callee)
            && names_avatar(ix, &func.steps())
         {
            found.push(func);
         }
      }
   }
   let build = match found[..] {
      [one] => one,
      [] => return Err(format!("nothing {OPS} calls names an item \"avatar\"")),
      _ => {
         return Err(format!(
            "{} functions {OPS} calls name an item \"avatar\"",
            found.len()
         ));
      },
   };
   // Another caller would get its items unlocked too.
   let callers = build.callers();
   if callers.len() != 1
      || !callers
         .iter()
         .all(|caller| ops.iter().any(|op| op.start == caller.start))
   {
      return Err(format!(
         "{build:?} has {} callers, not just the avatar_viewer op",
         callers.len()
      ));
   }
   Ok(build)
}

/// Whether `steps` write `avatar` as `avat` and `ar` side by side, from
/// immediates or, on arm64, registers holding them, or load the literal to
/// copy it.
fn names_avatar(ix: &Index<'_>, steps: &[Step]) -> bool {
   let copied = steps.iter().any(|step| {
      matches!(step.op, Op::Addr { target, .. }
         if ix.image.read(target, AVATAR.len()) == Some(AVATAR))
   });
   let mut stored = Vec::new();
   flow::walk(ix.isa, steps, |_, step, regs| {
      if let Op::Store {
         value,
         base,
         offset,
         size: size @ (2 | 4),
      } = step.op
         && let Some(imm) = flow::imm_of(value, regs)
      {
         stored.push((base, offset, size, imm));
      }
   });
   // From 101557 the tail is stored first.
   copied
      || stored.windows(2).any(|pair| {
         let ([head @ (.., 4, AVAT), tail @ (.., 2, AR)]
         | [tail @ (.., 2, AR), head @ (.., 4, AVAT)]) = pair
         else {
            return false;
         };
         head.0 == tail.0 && tail.1 == head.1 + 4
      })
}

/// Where the built `ViewerStart` keeps its items: the field the allocation
/// holding them is stored in, on the register that also gets the flags around
/// `hide_media_options` as an immediate and keeps its value between the two
/// stores.
fn items(ix: &Index<'_>, steps: &[Step], hide_options: isize) -> Found<isize> {
   let covers =
      |offset: isize, size: u8| (offset..offset + isize::from(size)).contains(&hide_options);
   let mut starts = steps.iter().enumerate().filter_map(|(at, step)| {
      let Op::Store {
         value,
         base,
         offset,
         size,
      } = step.op
      else {
         return None;
      };
      let immediate = match value {
         Value::Imm(_) => true,
         // arm64 has no store of an immediate, so it goes through a register.
         Value::Reg(reg) => {
            steps[..at]
               .iter()
               .rfind(|step| step.writes & 1 << reg != 0)
               .is_some_and(|step| matches!(step.op, Op::Imm { .. }))
         },
      };
      (immediate && size <= 2 && covers(offset, size)).then_some((at, base))
   });
   let (flags, start) = match (starts.next(), starts.next()) {
      (Some(start), None) => start,
      (None, _) => return Err("nothing writes the ViewerStart's flags".to_owned()),
      (Some(_), Some(_)) => return Err("the ViewerStart's flags are written twice".to_owned()),
   };
   let ret = ix.isa.ret();
   let mut stored = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let (base, slots) = match step.op {
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } => (base, [Some((value, offset)), None]),
         Op::StorePair {
            values: [first, second],
            base,
            offset,
            size: 8,
         } => (base, [Some((first, offset)), Some((second, offset + 8))]),
         _ => continue,
      };
      let (first, last) = (at.min(flags), at.max(flags));
      let kept = steps[first + 1..last]
         .iter()
         .all(|step| step.writes & 1 << start == 0);
      if base != start || !kept {
         continue;
      }
      for (value, offset) in slots.into_iter().flatten() {
         if returned(&steps[..at], value, ret) {
            stored.push(offset);
         }
      }
   }
   match stored[..] {
      [items] => Ok(items),
      _ => {
         Err(format!(
            "the ViewerStart gets {} allocations stored, not one",
            stored.len()
         ))
      },
   }
}

/// Whether `reg` holds what a call in `before` returned in `ret`, directly or
/// through moves. A register other than `ret` that a call leaves alone is one
/// the callee saves.
fn returned(before: &[Step], mut reg: Reg, ret: Reg) -> bool {
   for step in before.iter().rev() {
      if matches!(step.op, Op::Call(_)) && reg == ret {
         return true;
      }
      if step.writes & 1 << reg == 0 {
         continue;
      }
      let Op::Move { dst, src } = step.op else {
         return false;
      };
      if dst != reg {
         return false;
      }
      reg = src;
   }
   false
}

/// The offsets the `Serialize` loading `anchor` passes with each of `names`:
/// the field's address is set up as the fourth argument between the calls
/// around the load of its name as the second, and kept until the call.
fn fields<const N: usize>(ix: &Index<'_>, anchor: &[u8], names: [&[u8]; N]) -> Found<[isize; N]> {
   let what = String::from_utf8_lossy(anchor);
   let mut sites = Vec::new();
   for hit in ix.text(anchor) {
      sites.extend(ix.loads_of(hit..hit + 1).into_iter().map(|(site, _)| site));
   }
   let mut funcs = sites.iter().filter_map(|&site| ix.function(site));
   let serialize = match (funcs.next(), funcs.next()) {
      (Some(func), None) => func,
      (None, _) => return Err(format!("nothing loads {what}")),
      (Some(_), Some(_)) => return Err(format!("{} sites load {what}", sites.len())),
   };
   let (Some(name_reg), Some(field_reg)) = (ix.isa.arg(1), ix.isa.arg(3)) else {
      return Err("no argument registers".to_owned());
   };
   let steps = serialize.steps();
   let mut offsets = [0; N];
   for (slot, name) in offsets.iter_mut().zip(names) {
      let shown = String::from_utf8_lossy(name);
      let loaded = steps.iter().position(|step| {
         matches!(step.op, Op::Addr { reg, target } if reg == name_reg
            && ix.image.read(target, name.len()) == Some(name))
      });
      let Some(loaded) = loaded else {
         return Err(format!("{serialize:?} doesn't name {shown}"));
      };
      let is_call = |step: &Step| matches!(step.op, Op::Call(_));
      let from = steps[..loaded]
         .iter()
         .rposition(is_call)
         .map_or(0, |call| call + 1);
      let to = steps[loaded..]
         .iter()
         .position(is_call)
         .map_or(steps.len(), |call| loaded + call);
      let mut found = (from..to).filter_map(|at| {
         match steps[at].op {
            Op::Offset { reg, offset, .. } if reg == field_reg => Some((at, offset)),
            _ => None,
         }
      });
      let (Some((set, offset)), None) = (found.next(), found.next()) else {
         return Err(format!(
            "{serialize:?} passes no single address with {shown}"
         ));
      };
      if steps[set + 1..to]
         .iter()
         .any(|step| step.writes & 1 << field_reg != 0)
      {
         return Err(format!(
            "{serialize:?} changes the address it passes with {shown}"
         ));
      }
      *slot = offset;
   }
   Ok(offsets)
}
