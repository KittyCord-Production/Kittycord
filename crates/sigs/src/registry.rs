use std::collections::{
   BTreeMap,
   HashMap,
   HashSet,
};

use phoenix_hook::image::Image;

use crate::{
   Found,
   GATEWAY_HANDLER_FIELD,
   index::{
      Isa,
      Op,
      Reg,
      Value,
      op,
   },
};

/// Every Phoenix build has this event, so its entry seeds the walk.
const SEED: &str = "MESSAGE_CREATE";
/// Seeds the walk over the session/domain reducers (`READY_SUPPLEMENTAL`,
/// `RESUMED`, etc.) whose slice sits separately from the main registry or
/// domain table. On Windows that slice is one domain of a second descriptor
/// table, which is walked whole.
const DOMAIN_SEED: &str = "READY_SUPPLEMENTAL";
/// An event every client handles. macOS Phoenix keeps it, with others, in a
/// flat table apart from the domain tables, which is walked only when the
/// walks above miss it.
const SPLIT_SEED: &str = "MESSAGE_UPDATE";
const MAX_NAME: usize = 64;

/// The layouts of a `libdiscord` domain reducer descriptor.
#[derive(Clone, Copy)]
enum Descriptor {
   /// `{domain_name_ptr, domain_name_len, domain_id, slice_ptr, slice_len}`,
   /// the table holding [`SEED`].
   WithId,
   /// `{domain_name_ptr, domain_name_len, slice_ptr, slice_len}`, Windows'
   /// table holding the [`DOMAIN_SEED`] slice along with `settings`
   /// (`USER_SETTINGS_PROTO_UPDATE`), `soundboard`, `stickers` and others.
   WithoutId,
}

impl Descriptor {
   const fn words(self) -> usize {
      match self {
         Self::WithId => 5,
         Self::WithoutId => 4,
      }
   }

   const fn slice_word(self) -> usize {
      self.words() - 2
   }
}

#[derive(Debug, flub::Error)]
pub enum Error {
   #[error("no gateway table holds {seed}")]
   NotFound { seed: &'static str },
   #[error("{} gateway tables hold {seed}", .slots.len())]
   Ambiguous {
      seed:  &'static str,
      slots: Vec<usize>,
   },
}

/// A gateway event that exists in the loaded target. Only
/// [`GatewayRegistry`] makes these, so holding one proves the event is live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EventId(usize);

impl EventId {
   /// Position in [`GatewayRegistry::iter`] order.
   #[must_use]
   pub const fn index(self) -> usize {
      self.0
   }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GatewayEntry {
   pub name:    String,
   /// All registry table slots holding this event's `{name_ptr, name_len,
   /// handler}` record. Android has one slot per event; desktop builds can
   /// emit duplicate copies of the static domain table across codegen units.
   pub slots:   Vec<usize>,
   pub handler: usize,
}

/// The target's gateway registry, walked from `SEED`.
///
/// The walk crosses either a flat `{name_ptr, name_len, handler}` table
/// (Android) or `libdiscord`'s 40-byte per-domain descriptor table (Desktop),
/// plus any separate `DOMAIN_SEED` slice (`READY_SUPPLEMENTAL`, etc.), or the
/// whole 32-byte descriptor table holding it (Windows).
#[derive(Default)]
pub struct GatewayRegistry {
   entries: Vec<GatewayEntry>,
   by_name: HashMap<String, EventId>,
}

impl GatewayRegistry {
   pub fn locate(image: &Image<'_>) -> Result<Self, Error> {
      let mut entries = locate_primary(image)?;
      match walk_flat(image, DOMAIN_SEED) {
         Ok(domain) => {
            let table = session_table(image, &domain);
            merge_entries(&mut entries, domain);
            if let Some(table) = table {
               merge_entries(&mut entries, table);
            }
         },
         Err(Error::NotFound { .. }) => {},
         Err(err) => return Err(err),
      }

      // Windows build 2383 dispatches through a second copy of the table that
      // names events through its own strings, so every copy's slots are swapped.
      let split_only = !entries.iter().any(|entry| entry.name == SPLIT_SEED);
      for split in walk_split(image) {
         if split_only {
            // macOS dispatches MESSAGE_CREATE through the split table, whose
            // handler differs from the domain table's, which never runs.
            entries.retain(|known| {
               !split
                  .iter()
                  .any(|entry| entry.name == known.name && entry.handler != known.handler)
            });
         }
         merge_entries(&mut entries, split);
      }

      Ok(Self::from_entries(entries))
   }

   /// The registry [`Self::entries`] came from, on the same build.
   #[must_use]
   pub fn from_entries(entries: Vec<GatewayEntry>) -> Self {
      let by_name = entries
         .iter()
         .enumerate()
         .map(|(index, entry)| (entry.name.clone(), EventId(index)))
         .collect();
      Self { entries, by_name }
   }

   #[must_use]
   pub fn entries(&self) -> &[GatewayEntry] {
      &self.entries
   }

   #[must_use]
   pub fn id(&self, name: &str) -> Option<EventId> {
      self.by_name.get(name).copied()
   }

   /// # Panics
   ///
   /// When `id` came from another registry, which one process never has.
   #[must_use]
   pub fn entry(&self, id: EventId) -> &GatewayEntry {
      &self.entries[id.0]
   }

   pub fn iter(&self) -> impl Iterator<Item = (EventId, &GatewayEntry)> {
      self
         .entries
         .iter()
         .enumerate()
         .map(|(index, entry)| (EventId(index), entry))
   }

   /// The first word of a handler's `Ok`, the constant most handlers store
   /// through the hidden return pointer. Its niche moves between builds, and
   /// an `Ok` Phoenix reads as `Err` crashes it.
   pub fn ok_word(&self, image: &Image<'_>, isa: Isa) -> Found<u64> {
      let functions = image.functions();
      let mut votes = BTreeMap::<u64, usize>::new();
      let handlers = self
         .entries
         .iter()
         .map(|entry| {
            // Thumb handler pointers carry bit 0.
            if matches!(isa, Isa::Thumb2) { entry.handler & !1 } else { entry.handler }
         })
         .collect::<HashSet<usize>>();
      let mut sorted = handlers.iter().copied().collect::<Vec<usize>>();
      sorted.sort_unstable();
      for &handler in &handlers {
         let at = functions.partition_point(|&(start, _)| start <= handler);
         let listed = at.checked_sub(1).map(|at| functions[at]);
         let steps = match listed {
            Some((start, end)) if start == handler => op::decode(image, isa, start, end),
            Some((_, end)) if end > handler => continue,
            _ => {
               // Android builds since 359206 list only the C++ functions in
               // `.eh_frame_hdr`, so the next listed function or handler
               // bounds the decode and the handler's own flow ends it.
               let next_listed = functions.get(at).map_or(usize::MAX, |&(start, _)| start);
               let next_handler = sorted
                  .get(sorted.partition_point(|&start| start <= handler))
                  .copied()
                  .unwrap_or(usize::MAX);
               let bound = next_listed
                  .min(next_handler)
                  .min(handler.saturating_add(LONGEST_UNLISTED));
               flow_ended(op::decode(image, isa, handler, bound))
            },
         };
         // A handler that also returns an `Err` stores that tag too, so only
         // handlers storing one constant vote.
         let mut words = stored_results(&steps, isa).into_iter();
         if let (Some(word), None) = (words.next(), words.next()) {
            *votes.entry(word).or_default() += 1;
         }
      }
      let mut ranked = votes.into_iter().collect::<Vec<(u64, usize)>>();
      ranked.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
      match ranked[..] {
         [] => Err("no handler stores a constant result".to_owned()),
         [(word, count), (other, next), ..] if count < 2 * next => Err(format!(
            "handler results split between {word:#x} ({count}) and {other:#x} ({next})"
         )),
         [(word, _), ..] => Ok(word),
      }
   }
}

/// How far [`GatewayRegistry::ok_word`] decodes a handler no unwind entry
/// bounds. The longest handler 359201 arm64's unwind table bounds is 6908
/// bytes.
const LONGEST_UNLISTED: usize = 64 * 1024;

/// `steps` through the first `ret` or unconditional jump back or out of
/// `steps` that no earlier branch reaches past, where a function without
/// unwind bounds ends.
fn flow_ended(mut steps: Vec<op::Step>) -> Vec<op::Step> {
   let bound = steps.last().map_or(0, |step| step.at);
   let mut reach = 0;
   let end = steps.iter().position(|step| {
      match step.op {
         Op::Jump(target) if target <= step.at || target > bound => return step.at >= reach,
         Op::Branch(target) | Op::Jump(target) => reach = reach.max(target),
         Op::Ret => return step.at >= reach,
         _ => {},
      }
      false
   });
   if let Some(end) = end {
      steps.truncate(end + 1);
   }
   steps
}

/// The distinct pointer-sized constants `steps` store at offset 0 of the value
/// the hidden return pointer points at, following the pointer through moves
/// and spills to the stack or to slots off a frame register like `rbp`.
fn stored_results(steps: &[op::Step], isa: Isa) -> HashSet<u64> {
   let width = if matches!(isa, Isa::Thumb2) { 4 } else { 8 };
   let sp = isa.sp();
   let mut sret = HashSet::from([isa.sret()]);
   let mut spilled = HashSet::<(Reg, isize)>::new();
   let mut imms = HashMap::<Reg, u64>::new();
   let mut words = HashSet::new();
   let forget = |reg: Reg, sret: &mut HashSet<Reg>, imms: &mut HashMap<Reg, u64>| {
      sret.remove(&reg);
      imms.remove(&reg);
   };
   for step in steps {
      sret.retain(|&reg| step.writes & 1 << reg == 0);
      imms.retain(|&reg, _| step.writes & 1 << reg == 0);
      spilled.retain(|&(base, _)| base == sp || step.writes & 1 << base == 0);
      match step.op {
         Op::Imm { reg, value } => {
            sret.remove(&reg);
            imms.insert(reg, value);
         },
         Op::Move { dst, src } => {
            let (is_sret, imm) = (sret.contains(&src), imms.get(&src).copied());
            forget(dst, &mut sret, &mut imms);
            if is_sret {
               sret.insert(dst);
            }
            if let Some(imm) = imm {
               imms.insert(dst, imm);
            }
         },
         Op::Store {
            value: Value::Reg(reg),
            base,
            offset,
            size,
         } if size == width && !sret.contains(&base) => {
            if sret.contains(&reg) {
               spilled.insert((base, offset));
            } else {
               spilled.remove(&(base, offset));
            }
         },
         Op::Store {
            value,
            base,
            offset: 0,
            size,
         } if size == width && sret.contains(&base) => {
            let word = match value {
               Value::Imm(word) => Some(word),
               Value::Reg(reg) => imms.get(&reg).copied(),
            };
            words.extend(word);
         },
         Op::StorePair {
            values: [first, _],
            base,
            offset: 0,
            size,
         } if size == width && sret.contains(&base) => words.extend(imms.get(&first).copied()),
         Op::Load {
            reg,
            base,
            offset,
            size,
         } => {
            forget(reg, &mut sret, &mut imms);
            if size == width && spilled.contains(&(base, offset)) {
               sret.insert(reg);
            }
         },
         Op::Offset { reg, .. } => forget(reg, &mut sret, &mut imms),
         Op::LoadPair { regs, .. } => {
            for reg in regs {
               forget(reg, &mut sret, &mut imms);
            }
         },
         Op::Call(_) => {
            let clobbered = isa.caller_saved();
            sret.retain(|&reg| clobbered & (1 << reg) == 0);
            imms.retain(|&reg, _| clobbered & (1 << reg) == 0);
         },
         _ => {},
      }
   }
   words
}

/// Finds the primary event table(s) containing [`SEED`]. Supports both a
/// single flat table (Android) and one or more per-domain descriptor tables
/// (Desktop `libdiscord`).
fn locate_primary(image: &Image<'_>) -> Result<Vec<GatewayEntry>, Error> {
   let mut groups = table_entries(image, SEED, GATEWAY_HANDLER_FIELD);
   let mut seeds = groups.next().unwrap_or_default();
   seeds.sort_unstable();
   seeds.dedup();
   if seeds.is_empty() {
      return Err(Error::NotFound { seed: SEED });
   }

   // Try walking domain descriptor tables anchored at each seed slice first.
   let mut domain_entries = Vec::new();
   let mut all_domains = true;
   for &(slot, _) in &seeds {
      let slice_start = walk_slice_start(image, slot);
      let Some(found) = walk_domains_from_slice(image, slice_start, Descriptor::WithId) else {
         all_domains = false;
         break;
      };
      merge_entries(&mut domain_entries, found);
   }
   if all_domains && !domain_entries.is_empty() {
      // 2.0.101557 on Windows keeps a second copy of the domain table naming
      // its events through its own strings, and dispatches relationships
      // through that copy.
      for (slot, _) in groups.flatten() {
         let slice_start = walk_slice_start(image, slot);
         if let Some(found) = walk_domains_from_slice(image, slice_start, Descriptor::WithId) {
            merge_entries(&mut domain_entries, found);
         }
      }
      return Ok(domain_entries);
   }

   match seeds.as_slice() {
      [(slot, _)] => Ok(walk_from_slot(image, *slot)),
      _ => {
         Err(Error::Ambiguous {
            seed:  SEED,
            slots: seeds.iter().map(|(slot, _)| *slot).collect(),
         })
      },
   }
}

fn merge_entries(target: &mut Vec<GatewayEntry>, incoming: Vec<GatewayEntry>) {
   for entry in incoming {
      if let Some(existing) = target.iter_mut().find(|known| known.name == entry.name) {
         if existing.handler == entry.handler {
            for slot in entry.slots {
               if !existing.slots.contains(&slot) {
                  existing.slots.push(slot);
               }
            }
         }
      } else {
         target.push(entry);
      }
   }
}

fn entry(image: &Image<'_>, slot: usize) -> Option<GatewayEntry> {
   let ptr_size = image.pointer_width;
   let name = image.read_usize(slot)?;
   let len = image.read_usize(slot + ptr_size)?;
   let handler = image.read_usize(slot + 2 * ptr_size)?;
   // The linker merges adjacent `.ARM.exidx` entries with the same unwind
   // data, so a short Thumb handler can start inside the entry before it.
   let thumb_code = image.arm_exidx.is_some() && handler & 1 == 1 && image.is_code(handler);
   if !(1..=MAX_NAME).contains(&len) || !(image.is_function(handler) || thumb_code) {
      return None;
   }
   let name = image.read(name, len)?;
   if !name
      .iter()
      .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
   {
      return None;
   }
   Some(GatewayEntry {
      name: String::from_utf8(name.to_vec()).ok()?,
      slots: vec![slot],
      handler,
   })
}

fn walk_slice_start(image: &Image<'_>, start: usize) -> usize {
   let stride = 3 * image.pointer_width;
   let mut first = start;
   while let Some(previous) = first.checked_sub(stride)
      && entry(image, previous).is_some()
   {
      first = previous;
   }
   first
}

fn walk_from_slot(image: &Image<'_>, start: usize) -> Vec<GatewayEntry> {
   let stride = 3 * image.pointer_width;
   let first = walk_slice_start(image, start);
   (0..)
      .map(|index| first + index * stride)
      .map_while(|slot| entry(image, slot))
      .collect()
}

/// The one flat table holding `seed`. A match whose walk finds no neighbouring
/// record is skipped: 2.0.101086 keeps a `&str` naming `READY_SUPPLEMENTAL`
/// right before a vtable whose first word starts a function.
fn walk_flat(image: &Image<'_>, seed: &'static str) -> Result<Vec<GatewayEntry>, Error> {
   let mut seeds = table_entries(image, seed, 2 * image.pointer_width)
      .next()
      .unwrap_or_default();
   seeds.sort_unstable();
   seeds.dedup();
   let mut tables = seeds
      .iter()
      .map(|&(slot, _)| (slot, walk_from_slot(image, slot)))
      .filter(|(_, table)| table.len() >= 2)
      .collect::<Vec<_>>();
   match tables.len() {
      1 => Ok(tables.swap_remove(0).1),
      0 => Err(Error::NotFound { seed }),
      _ => {
         Err(Error::Ambiguous {
            seed,
            slots: tables.iter().map(|&(slot, _)| slot).collect(),
         })
      },
   }
}

/// Every flat table holding [`SPLIT_SEED`]. macOS and Windows keep two copies,
/// each naming the event through its own copy of the string, and dispatch
/// through the second.
fn walk_split(image: &Image<'_>) -> Vec<Vec<GatewayEntry>> {
   let ptr_size = image.pointer_width;
   let mut slots = image
      .find_bytes_iter(SPLIT_SEED.as_bytes())
      .flat_map(|string| image.pointers_to(string))
      .filter(|&slot| {
         image.read_usize(slot + ptr_size) == Some(SPLIT_SEED.len())
            && image
               .read_usize(slot + 2 * ptr_size)
               .is_some_and(|code| image.is_function(code))
      })
      .collect::<Vec<_>>();
   slots.sort_unstable();
   slots.dedup();
   slots
      .into_iter()
      .map(|slot| walk_from_slot(image, slot))
      .collect()
}

/// The [`Descriptor::WithoutId`] table holding the [`DOMAIN_SEED`] record
/// that `domain` (its flat walk) found. The flat walk can run into the slice
/// before the session one, so each record up to the seed is tried as the
/// slice start, and a table counts only if it holds the seed's own slot.
fn session_table(image: &Image<'_>, domain: &[GatewayEntry]) -> Option<Vec<GatewayEntry>> {
   let seed = domain.iter().find(|entry| entry.name == DOMAIN_SEED)?;
   let seed_slot = *seed.slots.first()?;
   domain
      .iter()
      .filter_map(|entry| entry.slots.first().copied())
      .filter(|&slot| slot <= seed_slot)
      .filter_map(|slot| walk_domains_from_slice(image, slot, Descriptor::WithoutId))
      .find(|table| {
         table
            .iter()
            .any(|entry| entry.name == DOMAIN_SEED && entry.slots.contains(&seed_slot))
      })
}

/// Walks every whole `libdiscord` domain table, laid out as `layout`, with a
/// descriptor pointing at `slice_start`. A table counts once it has two
/// domains, so a lone descriptor that happens to point there is skipped.
/// Desktop builds can hold duplicate copies of a table, which merge.
fn walk_domains_from_slice(
   image: &Image<'_>,
   slice_start: usize,
   layout: Descriptor,
) -> Option<Vec<GatewayEntry>> {
   let ptr_size = image.pointer_width;
   let domain_stride = layout.words() * ptr_size;
   let slice_field = layout.slice_word() * ptr_size;

   let mut starts = image
      .pointers_to(slice_start)
      .into_iter()
      .filter_map(|ptr_slot| ptr_slot.checked_sub(slice_field))
      .filter(|&desc| domain_entries(image, desc, layout).is_some())
      .map(|mut first| {
         while let Some(prev) = first.checked_sub(domain_stride)
            && domain_entries(image, prev, layout).is_some()
         {
            first = prev;
         }
         first
      })
      .collect::<Vec<_>>();
   starts.sort_unstable();
   starts.dedup();

   let mut out = Vec::new();
   for first in starts {
      let mut table = Vec::new();
      let mut domains = 0usize;
      let mut cur = first;
      while let Some(slice_entries) = domain_entries(image, cur, layout) {
         domains += 1;
         merge_entries(&mut table, slice_entries);
         cur += domain_stride;
      }
      if domains >= 2 {
         merge_entries(&mut out, table);
      }
   }
   (!out.is_empty()).then_some(out)
}

/// Parses one `libdiscord` domain descriptor at `addr`, laid out as `layout`.
fn domain_entries(image: &Image<'_>, addr: usize, layout: Descriptor) -> Option<Vec<GatewayEntry>> {
   let ptr_size = image.pointer_width;
   let name_ptr = image.read_usize(addr)?;
   let name_len = image.read_usize(addr + ptr_size)?;
   let known_id = match layout {
      Descriptor::WithId => image.read_usize(addr + 2 * ptr_size)? <= 1024,
      Descriptor::WithoutId => true,
   };
   let slice = addr + layout.slice_word() * ptr_size;
   let slice_ptr = image.read_usize(slice)?;
   let slice_len = image.read_usize(slice + ptr_size)?;

   // The hooks swap handlers through these slots as aligned words.
   if !(1..=MAX_NAME).contains(&name_len)
      || !known_id
      || slice_len > 256
      || slice_ptr % ptr_size != 0
   {
      return None;
   }
   let name = image.read(name_ptr, name_len)?;
   if !name
      .iter()
      .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
   {
      return None;
   }
   let stride = 3 * ptr_size;
   let mut out = Vec::with_capacity(slice_len);
   for index in 0..slice_len {
      out.push(entry(image, slice_ptr + index * stride)?);
   }
   Some(out)
}

/// `(slot, code)` for every `{name ptr, name len, ...}` entry named `key` whose
/// pointer `field` bytes in starts a function, grouped by the copy of `key`
/// they name it through, in address order.
fn table_entries<'image>(
   image: &'image Image<'_>,
   key: &'image str,
   field: usize,
) -> impl Iterator<Item = Vec<(usize, usize)>> + 'image {
   let ptr_size = image.pointer_width;
   let field = if field == GATEWAY_HANDLER_FIELD {
      2 * ptr_size
   } else {
      field
   };
   image
      .find_bytes_iter(key.as_bytes())
      .map(move |string| {
         image
            .pointers_to(string)
            .into_iter()
            .filter(|&slot| image.read_usize(slot + ptr_size) == Some(key.len()))
            .filter_map(|slot| Some((slot, image.read_usize(slot + field)?)))
            .filter(|&(_, code)| image.is_function(code))
            .collect::<Vec<_>>()
      })
      .filter(|group| !group.is_empty())
}
