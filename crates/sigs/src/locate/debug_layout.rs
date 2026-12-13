//! Field offsets from Discord's derived `Debug` impls.
//!
//! Each impl hands Discord's formatter one string naming the struct and its
//! fields, space separated, and an array of `(&field, vtable)` pairs in the
//! same order. Builds from 101321 dropped the serde impls of some UI types,
//! while their `Debug` impls stayed on every build.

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
      flow::{
         Regs,
         Val,
      },
      op::decode_head,
   },
   locate,
};

/// One field as a `Debug` impl lends it: its offset in the struct and the
/// `dyn Debug` vtable formatting it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
   pub offset: usize,
   pub vtable: usize,
}

impl Field {
   /// The size the vtable records for the field's type. The last field is
   /// lent as `&&T`, so its vtable is a reference's.
   pub fn size(self, ix: &Index<'_>) -> Option<usize> {
      ix.image.read_usize(self.vtable + 8)
   }

   /// The vtable's `fmt`.
   pub fn fmt(self, ix: &Index<'_>) -> Option<usize> {
      ix.image.read_usize(self.vtable + 24)
   }

   /// The first steps of the vtable's `fmt` and of the one it jumps on to,
   /// as `&&T`'s does after loading `&T`. Small ones such as `String`'s are
   /// often not split out as functions, so this decodes windows rather than
   /// looking functions up.
   pub fn fmt_head(self, ix: &Index<'_>) -> Vec<Step> {
      const WINDOW: usize = 64;
      let Some(fmt) = self.fmt(ix) else {
         return Vec::new();
      };
      let head = |at: usize| {
         let mut steps = ix.func(at).map_or_else(
            |_| decode_head(ix.image, ix.isa, at, at + WINDOW, 16),
            |func| func.head(16),
         );
         if let Some(end) = steps
            .iter()
            .position(|step| matches!(step.op, Op::Jump(_) | Op::Ret | Op::Call(_)))
         {
            steps.truncate(end + 1);
         }
         steps
      };
      let mut steps = head(fmt);
      if let Some(&Step {
         op: Op::Jump(next), ..
      }) = steps.last()
      {
         steps.extend(head(next));
      }
      steps
   }
}

/// The discriminant a fieldless enum's derived `Debug`, `field`'s, names
/// `variant`. The impl maps the discriminant byte through a table to a word
/// of one space-separated string of variant names.
pub fn variant(ix: &Index<'_>, field: Field, variant: &[u8]) -> Found<u8> {
   let (this, text, text_len) = (
      ix.isa.arg(0).ok_or("no argument registers")?,
      ix.isa.arg(1).ok_or("no argument registers")?,
      ix.isa.arg(2).ok_or("no argument registers")?,
   );
   let steps = locate::seeded_steps(ix, field.fmt_head(ix), &[(this, 0)]);
   let regs = locate::regs_of(ix, &steps);
   let (tail, blob, len) = steps
      .iter()
      .zip(&regs)
      .enumerate()
      .find_map(|(at, (step, regs))| {
         let tail = matches!(step.op, Op::Jump(_) | Op::Call(_));
         match (tail, reg(regs, text), reg(regs, text_len)) {
            (true, Val::Addr(blob), Val::Imm(len)) => Some((at, blob, usize::try_from(len).ok()?)),
            _ => None,
         }
      })
      .ok_or("enum Debug passes no variant names")?;
   let tables = steps[..tail]
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Addr { target, .. } if target != blob => Some(target),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let table = crate::one("enum Debug name tables", &tables)?;
   let names = ix
      .image
      .read(blob, len)
      .ok_or("enum Debug names are unreadable")?
      .split(|&b| b == b' ')
      .collect::<Vec<_>>();
   let index = names
      .iter()
      .position(|name| *name == variant)
      .ok_or_else(|| format!("enum Debug names no {}", String::from_utf8_lossy(variant)))?;
   let entries = ix
      .image
      .read(table, names.len())
      .ok_or("enum Debug name table is unreadable")?;
   let found = (0..names.len())
      .filter(|&at| usize::from(entries[at]) == index)
      .filter_map(|at| u8::try_from(at).ok())
      .collect::<Vec<_>>();
   crate::one(
      &format!("discriminants named {}", String::from_utf8_lossy(variant)),
      &found,
   )
}

/// Each of `wanted`'s fields in struct `name`, as every `Debug` impl of it
/// that decodes agrees. Each impl's own vtables are kept per field, since
/// duplicate impls carry duplicate vtables.
pub fn fields(ix: &Index<'_>, name: &[u8], wanted: &[&[u8]]) -> Found<Vec<Field>> {
   let mut found: Option<Vec<Field>> = None;
   for func in impls(ix, name) {
      let Some((names, lent)) = decode(ix, func) else {
         continue;
      };
      let picked = wanted
         .iter()
         .map(|want| {
            names
               .iter()
               .position(|field| field == want)
               .map(|at| lent[at])
               .ok_or_else(|| {
                  format!(
                     "{} has no field {}",
                     String::from_utf8_lossy(name),
                     String::from_utf8_lossy(want)
                  )
               })
         })
         .collect::<Found<Vec<_>>>()?;
      match &found {
         Some(earlier)
            if earlier
               .iter()
               .zip(&picked)
               .any(|(a, b)| a.offset != b.offset) =>
         {
            return Err(format!(
               "{} Debug impls disagree on field offsets",
               String::from_utf8_lossy(name)
            ));
         },
         Some(_) => {},
         None => found = Some(picked),
      }
   }
   found.ok_or_else(|| format!("no {} Debug impl decodes", String::from_utf8_lossy(name)))
}

/// The functions loading a field-name string that starts with `name `.
fn impls<'a>(ix: &'a Index<'a>, name: &[u8]) -> Vec<Func<'a>> {
   let needle = [name, b" "].concat();
   let mut funcs = ix
      .text(&needle)
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .collect::<Vec<_>>();
   funcs.sort_unstable_by_key(|f| f.start);
   funcs.dedup_by_key(|f| f.start);
   funcs
}

/// The field names a `Debug` impl passes, and the field it lends for each.
///
/// Discord's formatter takes `(f, names, names_len)` and then either the
/// `(&field, vtable)` pairs themselves, for up to five fields, or a pointer to
/// an array of them and their count. The impl's `self` is the struct, or a
/// reference to it for `&T`'s impl, and the last field goes through a local
/// holding its address, as `&&T`.
fn decode(ix: &Index<'_>, func: Func<'_>) -> Option<(Vec<Vec<u8>>, Vec<Field>)> {
   let (this, text, text_len) = (ix.isa.arg(0)?, ix.isa.arg(1)?, ix.isa.arg(2)?);
   let steps = locate::seeded_steps(ix, func.steps(), &[(this, 0)]);
   let regs = locate::regs_of(ix, &steps);
   let call = steps.iter().zip(&regs).position(|(step, regs)| {
      matches!(step.op, Op::Call(_) | Op::Jump(_)) && matches!(reg(regs, text), Val::Addr(_))
   })?;
   let before = &regs[call];
   let (Val::Addr(at), Val::Imm(len)) = (reg(before, text), reg(before, text_len)) else {
      return None;
   };
   let blob = ix.image.read(at, usize::try_from(len).ok()?)?;
   let mut words = blob.split(|&b| b == b' ').map(<[u8]>::to_vec);
   words.next()?;
   let names = words.collect::<Vec<_>>();

   let word = |slot: isize| word_at(ix, &steps[..call], &regs[..call], slot);
   let offset = |value: Val| -> Option<usize> {
      match value {
         Val::Stack(_) => usize::try_from(locate::arg_offset(value)?).ok(),
         Val::Spilled { slot, bias } if locate::arg_offset(Val::Stack(slot)) == Some(0) => {
            usize::try_from(bias).ok()
         },
         _ => None,
      }
   };
   let field = |pointer: Val, vtable: Val| -> Option<Field> {
      let pointer = match (offset(pointer), pointer) {
         (None, Val::Stack(local)) => word(local)?,
         _ => pointer,
      };
      let Val::Addr(vtable) = vtable else {
         return None;
      };
      Some(Field {
         offset: offset(pointer)?,
         vtable,
      })
   };
   let first = arg(ix, before, word, 3)?;
   let lent = if offset(first).is_some() {
      (0..names.len())
         .map(|index| {
            field(
               arg(ix, before, word, 3 + 2 * index)?,
               arg(ix, before, word, 4 + 2 * index)?,
            )
         })
         .collect::<Option<Vec<_>>>()?
   } else {
      let Val::Stack(array) = first else {
         return None;
      };
      (0..names.len())
         .map(|index| {
            let slot = array + isize::try_from(index * 16).ok()?;
            field(word(slot)?, word(slot + 8)?)
         })
         .collect::<Option<Vec<_>>>()?
   };
   Some((names, lent))
}

/// Integer argument `index` at a call whose registers are `regs`, reading
/// stack arguments through `word`.
fn arg(
   ix: &Index<'_>,
   regs: &Regs,
   word: impl Fn(isize) -> Option<Val>,
   index: usize,
) -> Option<Val> {
   if let Some(at) = ix.isa.arg(index) {
      return Some(reg(regs, at));
   }
   let Val::Stack(sp) = reg(regs, ix.isa.sp()) else {
      return None;
   };
   let (registers, shadow) = match ix.isa {
      Isa::X86_64 { win64: true } => (4, 0x20),
      Isa::X86_64 { win64: false } => (6, 0),
      _ => return None,
   };
   word(sp + shadow + isize::try_from(8 * (index - registers)).ok()?)
}

/// The last word `steps` store or push into stack slot `slot`.
fn word_at(ix: &Index<'_>, steps: &[Step], regs: &[Regs], slot: isize) -> Option<Val> {
   steps.iter().zip(regs).rev().find_map(|(step, regs)| {
      if let Op::Store {
         value: Value::Reg(value),
         base,
         offset,
         size: 8,
      } = step.op
      {
         let Val::Stack(at) = reg(regs, base) else {
            return None;
         };
         return (at + offset == slot).then(|| reg(regs, value));
      }
      let pushed = pushed_reg(ix, step)?;
      let Val::Stack(sp) = reg(regs, ix.isa.sp()) else {
         return None;
      };
      (sp - 8 == slot).then(|| reg(regs, pushed))
   })
}

/// The register an x86 `push r64` stores, which `Op` leaves as `Op::Other`.
fn pushed_reg(ix: &Index<'_>, step: &Step) -> Option<Reg> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Mnemonic,
      OpKind,
   };
   if !matches!(step.native, Native::X86(Mnemonic::Push)) {
      return None;
   }
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let insn = Decoder::new(64, code, DecoderOptions::NONE).decode();
   (insn.op0_kind() == OpKind::Register && insn.op0_register().is_gpr64())
      .then(|| Reg::try_from(insn.op0_register().number()).ok())?
}

fn reg(regs: &Regs, reg: Reg) -> Val {
   regs[usize::from(reg)]
}
