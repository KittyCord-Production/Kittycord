//! The shipped slot list and the check that a Phoenix build still matches it.

use std::collections::BTreeSet;

use super::{
   Base,
   Rgba,
   aliases::ALIASES,
};

/// How a slot's name was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Confidence {
   /// The binary names the slot itself.
   Anchor,
   /// The only name that fits in sorted order whose four stock colors match.
   ValueAndOrder,
   /// The only name left in its gap, with no value evidence.
   OrderOnly,
   /// No single name fits. [`Slot::ties`] holds the candidates, if any.
   Unknown,
}

impl Confidence {
   /// Whether a theme may write the slot. Order-only and unknown names could
   /// be wrong, and a wrong name recolors an unrelated part of the app.
   #[must_use]
   pub const fn paints(self) -> bool {
      matches!(self, Self::Anchor | Self::ValueAndOrder)
   }
}

/// The raw palette color a slot is defined with on one base.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawRef {
   /// Upper snake case (`NEUTRAL_66`).
   pub name:    &'static str,
   pub opacity: f32,
}

/// One slot of the shipped list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
   /// Snake case token name, empty when [`Confidence::Unknown`].
   pub name:       &'static str,
   pub confidence: Confidence,
   /// Other names with the same stock colors that sort into this slot: the
   /// mobile token may be any of them, so a theme setting one of them writes
   /// the slot.
   pub ties:       &'static [&'static str],
   /// Stock color per [`Base`] as `0xRRGGBBAA`.
   pub stock:      [u32; 4],
   /// Raw color per [`Base`], where a source defines the slot with one whose
   /// value matches the table.
   pub raw:        [Option<RawRef>; 4],
}

impl Slot {
   /// Whether `name` (snake case) names this slot or one of its ties.
   #[must_use]
   pub fn answers_to(&self, name: &str) -> bool {
      self.name == name || self.ties.contains(&name)
   }
}

const fn raw(name: &'static str, opacity: f32) -> RawRef {
   RawRef { name, opacity }
}

/// Every slot of current Phoenix builds, in table order.
pub static SLOTS: &[Slot] = &include!("slots.in");

/// The web client's remap of legacy raw colors onto the refreshed palette.
///
/// For example `PRIMARY_600` to `NEUTRAL_69`, sorted by legacy name. Mobile
/// tables use the refreshed names.
pub static RAW_ALIASES: &[(&str, &str)] = &include!("raw_aliases.in");

/// Share of fingerprinted slots that must keep their shipped stock colors, in
/// tenths. A shifted list keeps about 8 percent; the slack is for Discord
/// recoloring a few tokens between builds.
const FINGERPRINT_TENTHS: usize = 9;

/// Why a build does not fit the shipped list.
#[derive(Debug, flub::Error)]
pub enum Mismatch {
   #[error("the binary has {found} color slots, the shipped list {expected}")]
   SlotCount { found: usize, expected: usize },
   #[error("the {base:?} color table has {found} slots, not {expected}")]
   TableLength {
      base:     Base,
      found:    usize,
      expected: usize,
   },
   #[error(
      "{misplaced} slot names the binary gives are not where the list has them and {missing} \
       listed anchors are missing ({example})"
   )]
   Anchors {
      misplaced: usize,
      missing:   usize,
      example:   String,
   },
   #[error("{matched} of {checked} slots keep their shipped colors, {required} required")]
   Fingerprint {
      matched:  usize,
      checked:  usize,
      required: usize,
   },
}

/// The shipped list, checked against one build, with that build's stock
/// tables.
#[derive(Clone, Debug)]
pub struct SlotMap {
   pub(super) stock:   [Vec<Rgba>; 4],
   recolored:          Vec<usize>,
   /// Each slot a theme may write, with the names that write it in priority
   /// order: its own, its ties, then [`ALIASES`] rows.
   pub(super) plan:    Vec<(usize, Vec<&'static str>)>,
   /// Every name in `plan`.
   pub(super) reaches: BTreeSet<&'static str>,
}

fn plan() -> Vec<(usize, Vec<&'static str>)> {
   SLOTS
      .iter()
      .enumerate()
      .filter(|(_, slot)| slot.confidence.paints())
      .map(|(at, slot)| {
         let aliased = ALIASES
            .iter()
            .filter(|alias| alias.to.contains(&slot.name))
            .map(|alias| alias.from);
         let mut names: Vec<&'static str> = Vec::new();
         for name in std::iter::once(slot.name)
            .chain(slot.ties.iter().copied())
            .chain(aliased)
         {
            if !names.contains(&name) {
               names.push(name);
            }
         }
         (at, names)
      })
      .collect()
}

/// Whether `value` is within 1/255 of the 8-bit channel `byte`.
fn near(value: f32, byte: u8) -> bool {
   value.mul_add(255.0, -f32::from(byte)).abs() <= 1.0 + 1.0e-3
}

fn keeps_stock(slot: &Slot, stock: &[&[Rgba]; 4], at: usize) -> bool {
   Base::ALL.iter().all(|base| {
      let shipped = slot.stock[base.index()].to_be_bytes();
      stock[base.index()]
         .get(at)
         .is_some_and(|rgba| rgba.iter().zip(shipped).all(|(&v, b)| near(v, b)))
   })
}

fn check_anchors<S: AsRef<str>>(binary_names: &[(S, usize)]) -> Result<(), Mismatch> {
   let mut misplaced = 0;
   let mut example = String::new();
   for (name, offset) in binary_names {
      let name = name.as_ref();
      let at = (offset % size_of::<Rgba>() == 0).then_some(offset / size_of::<Rgba>());
      if at
         .and_then(|at| SLOTS.get(at))
         .is_some_and(|slot| slot.name == name)
      {
         continue;
      }
      misplaced += 1;
      if example.is_empty() {
         let listed = SLOTS.iter().position(|slot| slot.name == name);
         example = format!("{name} at offset {offset:#x}, listed at {listed:?}");
      }
   }
   let mut missing = 0;
   for slot in SLOTS
      .iter()
      .filter(|slot| slot.confidence == Confidence::Anchor)
   {
      if !binary_names
         .iter()
         .any(|(name, _)| name.as_ref() == slot.name)
      {
         missing += 1;
         if example.is_empty() {
            example = format!("{} not named by the binary", slot.name);
         }
      }
   }
   if misplaced + missing == 0 {
      Ok(())
   } else {
      Err(Mismatch::Anchors {
         misplaced,
         missing,
         example,
      })
   }
}

impl SlotMap {
   /// Checks a build against the shipped list: `slot_count` is its table size
   /// over 16, `binary_names` the `(name, byte offset)` pairs it names itself,
   /// and `stock` its four tables in [`Base`] order. Theming must stay off on
   /// a build this refuses.
   pub fn validate<S: AsRef<str>>(
      slot_count: usize,
      binary_names: &[(S, usize)],
      stock: [&[Rgba]; 4],
   ) -> Result<Self, Mismatch> {
      if slot_count != SLOTS.len() {
         return Err(Mismatch::SlotCount {
            found:    slot_count,
            expected: SLOTS.len(),
         });
      }
      for base in Base::ALL {
         let found = stock[base.index()].len();
         if found != slot_count {
            return Err(Mismatch::TableLength {
               base,
               found,
               expected: slot_count,
            });
         }
      }
      check_anchors(binary_names)?;

      let mut checked = 0;
      let mut recolored = Vec::new();
      for (at, slot) in SLOTS.iter().enumerate() {
         if !slot.confidence.paints() {
            continue;
         }
         checked += 1;
         if !keeps_stock(slot, &stock, at) {
            recolored.push(at);
         }
      }
      let matched = checked - recolored.len();
      let required = (checked * FINGERPRINT_TENTHS).div_ceil(10);
      if matched < required {
         return Err(Mismatch::Fingerprint {
            matched,
            checked,
            required,
         });
      }
      let plan = plan();
      let reaches = plan
         .iter()
         .flat_map(|(_, names)| names.iter().copied())
         .collect();
      Ok(Self {
         stock: stock.map(<[Rgba]>::to_vec),
         recolored,
         plan,
         reaches,
      })
   }

   /// The number of slots per table.
   #[must_use]
   pub const fn len(&self) -> usize {
      self.stock[0].len()
   }

   /// Always false: a build with no slots fails validation.
   #[must_use]
   pub const fn is_empty(&self) -> bool {
      self.stock[0].is_empty()
   }

   /// The build's own tables, as validated.
   #[must_use]
   pub const fn stock(&self) -> &[Vec<Rgba>; 4] {
      &self.stock
   }

   /// The slot a theme may write under `name` (snake case), by its own name.
   #[must_use]
   pub fn slot_of(&self, name: &str) -> Option<usize> {
      self
         .plan
         .iter()
         .find(|(at, _)| SLOTS[*at].name == name)
         .map(|(at, _)| *at)
   }

   /// Fingerprinted slots whose stock colors differ from the shipped list,
   /// which Discord recolored since the list was made.
   #[must_use]
   pub fn recolored(&self) -> &[usize] {
      &self.recolored
   }
}
