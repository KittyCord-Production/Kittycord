//! Discord's `progress::ProgressBar`.
//!
//! Read off the native survey, which builds one by `new(id, label)`, writes
//! its range and value in place, sets `value_text` and hands it to a
//! `div.child` wrapper that calls `into_any_element`.

use crate::{
   Found,
   index::{
      Index,
      Op,
      flow::Val,
   },
   locate::{
      abi::{
         Abi,
         Arg::{
            Ptr,
            Scalar,
         },
      },
      hosted::{
         Stored,
         anchored_calls,
         extent,
         inlined,
         is_addr,
         slot_stores,
      },
   },
};

const ANCHOR: &[u8] = b"native-survey-progress";
/// The tail of the type name `into_any_element` stores, `leyline::` on
/// current builds and `mana_html::` on older ones.
const TYPE_NAME: &[u8] = b"::progress::ProgressBar";
/// `100.0_f32`, the range's default end.
const HUNDRED: u64 = 0x42C8_0000;
/// The `None` of an `Option<SharedString>`, the tag byte past the last kind.
const NONE: u64 = 0xFF;
/// The size `new` picks, the largest of four.
const LARGEST: u64 = 3;

/// Discord's `ProgressBar` builders and the fields Discord's own call sites
/// write in place. Each builder takes its return slot first.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Progress {
   /// `ProgressBar::new(sret, id ptr, id len, &SharedString, &Location)`:
   /// the id as a `&'static str`, the accessibility label moved out of the
   /// `SharedString`, and the caller's `Location` (`#[track_caller]`, hashed
   /// into the bar).
   pub new:           usize,
   /// `ProgressBar::value_text(sret, self, &SharedString)`, what screen
   /// readers announce in place of the percentage.
   pub value_text:    usize,
   /// `into_any_element(sret, &self, &Location)`.
   pub into_any:      usize,
   /// The `f32` fields `new` leaves at 0, 0 and 100. The bar fills
   /// `(value - min) / (max - min)` of its width, clamped.
   pub value:         usize,
   pub min:           usize,
   pub max:           usize,
   /// `bool`, `false` from `new`: an animated sweep in place of the fill.
   pub indeterminate: usize,
   /// `bool`, `true` from `new`: animate the fill between values.
   pub animate:       usize,
   /// `u8` index into the bar's heights, 3 (the tallest) from `new`.
   pub size_variant:  usize,
   /// The `Option<SharedString>` `value_text` sets.
   pub text:          usize,
   pub size:          usize,
}

/// The builders, or `None` on a build that inlines `new`, which then has
/// none to call.
pub fn progress(ix: &Index<'_>) -> Found<Option<Progress>> {
   let (page, hit, calls) = anchored_calls(ix, ANCHOR)?;
   if inlined(ix, &page, hit) {
      return Ok(None);
   }
   let len = u64::try_from(ANCHOR.len()).map_err(|err| err.to_string())?;
   let at = calls
      .iter()
      .position(|call| is_addr(call.args[0], hit) && call.args[1] == Val::Imm(len))
      .ok_or_else(|| format!("{page:?} doesn't make a ProgressBar"))?;
   let calls = &calls[at..];
   let new = calls[0].callee;

   let stored = slot_stores(ix, new)?;
   let max = only(&stored, 4, HUNDRED).ok_or("no 100.0 range end in ProgressBar::new")?;
   let value = max
      .checked_sub(8)
      .ok_or_else(|| format!("range end at {max:#x}"))?;
   // `value` and `min` sit before `max`, both zero.
   if (value..max).any(|at| byte_at(&stored, at) != Some(0)) {
      return Err(format!("ProgressBar::new doesn't zero {value:#x}..{max:#x}"));
   }
   let (indeterminate, animate) = (max + 4, max + 5);
   if byte_at(&stored, indeterminate) != Some(0) || byte_at(&stored, animate) != Some(1) {
      return Err(format!("no animation flags past {max:#x}"));
   }
   let size_variant = only(&stored, 1, LARGEST).ok_or("no size byte in ProgressBar::new")?;
   let text = only(&stored, 1, NONE).ok_or("no value text in ProgressBar::new")?;

   // `value_text` drops the text it replaces, testing its tag for `None`.
   let (setter, value_text) = calls[1..]
      .iter()
      .enumerate()
      .filter(|(_, call)| call.callee != new)
      .find(|(_, call)| {
         ix.func(call.callee).is_ok_and(|func| {
            func.flat_steps().iter().take(16).any(|step| {
               matches!(step.op, Op::Cmp { value: NONE, .. })
                  || matches!(step.op, Op::Load { offset, size: 1, .. }
                     if usize::try_from(offset) == Ok(text))
                  || matches!(step.op, Op::CmpMem { offset, size: 1, value: NONE, .. }
                     if usize::try_from(offset) == Ok(text))
            })
         })
      })
      .map(|(at, call)| (at + 1, call.callee))
      .ok_or("ProgressBar::value_text not found")?;

   // `div.child(bar)` calls `into_any_element`, which names the type.
   let named = ix.literal(TYPE_NAME);
   let into_any = calls[setter + 1..]
      .iter()
      .find_map(|call| {
         let callee = ix.func(call.callee).ok()?;
         std::iter::once(call.callee)
            .chain(callee.calls())
            .find(|&func| named.iter().any(|named| named.start == func))
      })
      .ok_or("ProgressBar's into_any_element not found")?;

   let size = extent(ix, new, 8)?;
   if [text + 24, size_variant + 1, animate + 1]
      .iter()
      .any(|&end| end > size)
   {
      return Err(format!("fields past a {size:#x}-byte ProgressBar"));
   }
   Abi::sret(&[Ptr, Scalar, Ptr, Ptr]).check(ix, "ProgressBar::new", new)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "ProgressBar::into_any", into_any)?;
   Ok(Some(Progress {
      new,
      value_text,
      into_any,
      value,
      min: value + 4,
      max,
      indeterminate,
      animate,
      size_variant,
      text,
      size,
   }))
}

/// The offset of the only `size`-byte store of `value`.
fn only(stored: &[Stored], size: usize, value: u64) -> Option<usize> {
   let found = stored
      .iter()
      .filter(|store| store.size == size && store.value == Some(value))
      .filter_map(|store| usize::try_from(store.offset).ok())
      .collect::<Vec<usize>>();
   match found[..] {
      [offset] => Some(offset),
      _ => None,
   }
}

/// The constant byte the last store over `at` leaves there.
fn byte_at(stored: &[Stored], at: usize) -> Option<u8> {
   let (store, shift) = stored.iter().rev().find_map(|store| {
      let start = usize::try_from(store.offset).ok()?;
      let shift = at.checked_sub(start).filter(|&shift| shift < store.size)?;
      Some((store, shift))
   })?;
   let byte = store.value?.checked_shr(u32::try_from(shift * 8).ok()?).unwrap_or(0);
   u8::try_from(byte & 0xFF).ok()
}
