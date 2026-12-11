//! `flag_override: Option<bool>` in the store state, the field the staff hook
//! flips, found from the readers in `ops/experiments.rs`.
//!
//! Those readers take the state's read lock into a guard on the stack, then
//! read the flag's discriminant and payload through it. Of the field pairs
//! they read, the flag is the one every build reads through a guard.
//!
//! Offsets are from what the gateway handler's first argument points at. On
//! x86 that is the state, `LOCK_DATA` past the lock the guard holds. On arm64
//! it is the lock itself, so the guard's offset stands. Windows, macOS and a
//! Pixel (357200) showed the staff settings at these offsets, and macOS shows
//! nothing at the state read it also makes 0x10 lower.

use std::{
   collections::{
      BTreeMap,
      HashMap,
   },
   fmt,
};

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   StaffField,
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
         self,
         Val,
      },
   },
};

/// Where std's futex `RwLock<T>` keeps `T`, after its two `u32` atomics and the
/// poison flag.
const LOCK_DATA: isize = 0x10;

/// How many instructions may separate the discriminant read from the payload
/// read, or from a branch to it and the branch's target from it.
const PAIR_REACH: usize = 3;

/// A field read through a guard, its offset counted through the adds that
/// moved the guard's pointer, and the call that filled the guard.
#[derive(Clone, Copy)]
struct Read {
   step:   usize,
   base:   Reg,
   offset: isize,
   lock:   usize,
}

/// The 4- and 8-byte reads and in-place compares in `func` whose base is a
/// pointer loaded from a stack slot a call filled.
fn reads(ix: &Index<'_>, steps: &[Step]) -> Vec<Read> {
   let sp = usize::from(ix.isa.sp());
   // The call that last filled each stack slot it was passed the address of.
   let mut filled = HashMap::<isize, usize>::new();
   let mut out = Vec::new();
   flow::walk(ix.isa, steps, |step, at, regs| {
      let mut read = |base: Reg, offset: isize| {
         if let Val::Spilled { slot, bias } = regs[usize::from(base)]
            && let Some(&lock) = filled.get(&slot)
         {
            out.push(Read {
               step,
               base,
               offset: bias + offset,
               lock,
            });
         }
      };
      match at.op {
         Op::Load {
            base,
            offset,
            size: 4 | 8,
            ..
         }
         | Op::CmpMem { base, offset, .. } => read(base, offset),
         Op::Call(callee) => {
            for (reg, val) in regs.iter().enumerate() {
               if let Val::Stack(slot) = *val
                  && reg != sp
               {
                  filled.insert(slot, callee);
               }
            }
         },
         _ => {},
      }
   });
   out
}

/// Whether the guard `lock` fills points at the lock itself, so reads through
/// it land `LOCK_DATA` past the state's fields: it stores into the guard the
/// register it ran an atomic on.
fn points_at_lock(ix: &Index<'_>, lock: usize) -> bool {
   let Ok(func) = ix.func(lock) else {
      return false;
   };
   let steps = func.steps();
   let atomics = steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Atomic { base, offset: 0 } => Some(base),
            _ => None,
         }
      })
      .collect::<Vec<Reg>>();
   steps.iter().any(|step| {
      matches!(step.op,
         Op::Store { value: Value::Reg(value), offset: 0, size: 8, .. } if atomics.contains(&value))
   })
}

/// The tags of the `(tag, tag + 8)` pairs read off one guard close together,
/// in state offsets. Windows arm64 moves the payload read out of line, to
/// where a `cbz` or `cbnz` on the tag goes.
fn pairs(
   ix: &Index<'_>,
   steps: &[Step],
   reads: &[Read],
   headers: &mut HashMap<usize, isize>,
) -> Vec<isize> {
   let x86 = !matches!(ix.isa, Isa::Aarch64 | Isa::Thumb2);
   let index_of = steps
      .iter()
      .enumerate()
      .map(|(index, step)| (step.at, index))
      .collect::<HashMap<usize, usize>>();
   let near = |from: usize, to: usize| to > from && to - from <= PAIR_REACH;
   let follows = |tag: usize, value: usize| {
      let Op::Load { reg, .. } = steps[tag].op else {
         return near(tag, value);
      };
      near(tag, value)
         || steps.iter().skip(tag + 1).take(PAIR_REACH).any(|step| {
            matches!(step.native, Native::Arm64(Insn::Cbz { rt, target, .. })
               if rt == reg
                  && index_of.get(&target).is_some_and(|&to| to == value || near(to, value)))
         })
   };
   let mut tags = reads
      .iter()
      .flat_map(|tag| {
         reads
            .iter()
            .filter(|value| {
               value.base == tag.base
                  && value.offset == tag.offset + 8
                  && follows(tag.step, value.step)
            })
            .map(|_| *tag)
      })
      .map(|tag| {
         let header = *headers.entry(tag.lock).or_insert_with(|| {
            if x86 && points_at_lock(ix, tag.lock) {
               LOCK_DATA
            } else {
               0
            }
         });
         tag.offset - header
      })
      .filter(|&tag| tag > 0)
      .collect::<Vec<isize>>();
   tags.sort_unstable();
   tags.dedup();
   tags
}

/// The armeabi-v7a hook point, `bool is_staff(&Store, int force)`: the reader
/// whose first branch is `cbz`/`cbnz` on `force`. The other targets patch the
/// field.
fn thumb_check(ix: &Index<'_>, readers: &[Func<'_>]) -> Option<usize> {
   let force = ix.isa.arg(1)?;
   let tests_force = |func: &Func<'_>| {
      func
         .steps()
         .iter()
         .find(|step| matches!(step.op, Op::Branch(_)))
         .is_some_and(|step| {
            matches!(step.native, Native::Thumb(hw)
               if hw & 0xF500 == 0xB100 && (hw & 7) as Reg == force)
         })
   };
   let checks = readers
      .iter()
      .filter(|func| tests_force(func))
      .map(|func| func.start)
      .collect::<Vec<usize>>();
   match checks[..] {
      [only] => Some(only),
      _ => None,
   }
}

/// `flag_override`, and on armeabi-v7a the check function the runtime hooks.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Staff {
   pub field: StaffField,
   pub check: Option<usize>,
}

impl fmt::Display for Staff {
   fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
      write!(
         out,
         "tag {:#x}, value {:#x}",
         self.field.tag, self.field.value
      )?;
      self
         .check
         .map_or(Ok(()), |check| write!(out, ", check {check:#x}"))
   }
}

/// The pair the most experiments.rs readers take through a guard, one vote per
/// reader.
pub fn staff(ix: &Index<'_>) -> Found<Staff> {
   let mut headers = HashMap::new();
   let mut votes = BTreeMap::<isize, Vec<Func<'_>>>::new();
   for func in ix.source("ops/experiments.rs") {
      let steps = func.steps();
      for tag in pairs(ix, &steps, &reads(ix, &steps), &mut headers) {
         votes.entry(tag).or_default().push(func);
      }
   }
   let mut ranked = votes.into_iter().collect::<Vec<(isize, Vec<Func<'_>>)>>();
   ranked.sort_by_key(|(_, readers)| std::cmp::Reverse(readers.len()));
   let [(tag, readers), rest @ ..] = &ranked[..] else {
      return Err("no experiments.rs reader takes a field pair through a guard".to_owned());
   };
   if let Some((other, _)) = rest.first().filter(|(_, next)| next.len() == readers.len()) {
      return Err(format!(
         "staff pair ties at {} readers between {tag:#x} and {other:#x}",
         readers.len()
      ));
   }
   let tag = usize::try_from(*tag).map_err(|_| "negative staff offset")?;
   let check = if ix.isa == Isa::Thumb2 {
      Some(thumb_check(ix, readers).ok_or("no reader tests its force argument first")?)
   } else {
      None
   };
   Ok(Staff {
      field: StaffField {
         tag,
         value: tag + 8,
      },
      check,
   })
}
