//! The `BlobMask` a collapsed server folder draws its servers' icons into,
//! one layer each, and what a hook needs to draw one picture there instead.

use crate::{
   Found,
   index::{
      Index,
      Isa,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Regs,
         Val,
      },
   },
   locate::{
      rail,
      scale_fade::ScaleFadeLayout,
   },
   one,
};

pub const MEDIA_BADGE: &[u8] = b"guild-folder-media-badge";
pub const FOLDER: &[u8] = b"folder";
/// How far past the layer's start its kind is looked for.
const MAX_SOURCE: isize = 0x40;
/// One for a collapsed folder and one while it opens.
const GRID_SITES: usize = 2;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct FolderGrid {
   /// `fn(out: &mut BlobMask, id: &ElementId, color: &(u32, Hsla), guilds:
   /// *const Arc<Guild>, count: usize, badge: &Badge, slide: f32, usize,
   /// usize, [name: &str,] cx) -> out`, with `name` where
   /// [`Self::takes_name`].
   pub grid:      usize,
   /// `BlobMask::layer(out: &mut BlobMask, self: &mut BlobMask, layer:
   /// &Layer) -> out`, moving `self` into `out`.
   pub layer:     usize,
   /// Integer arguments [`Self::grid`] takes, from the highest stack slot it
   /// reads. A float counts only where Win64 gives it a slot.
   pub args:      Option<usize>,
   pub mask_size: usize,
   pub layout:    LayerLayout,
   /// `<ImageSource as From<&str>>::from(out, ptr, len) -> out`, which reads
   /// a string that parses as no URL as an asset path.
   pub source:    usize,
   /// `fn(out: &mut ElementId, name: *const u8, len: usize, id: u64) -> out`.
   pub folder_id: usize,
   /// x86-64 only. arm64 sets the tag in an outlined stub the walk cannot see
   /// into, and `scale_fade` reads the same layout there.
   pub id:        Option<IdLayout>,
   /// Whether [`Self::grid`] takes [`MEDIA_BADGE`] as a `&str` just before
   /// `cx`, which the folder hands it since 2.0.100825.
   pub takes_name: bool,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct IdLayout {
   pub tag_at: usize,
   pub tag:    u8,
   pub key_at: usize,
}

/// A layer is its `ImageSource`, then [`FIELDS`] `u16`s: its kind, four
/// corner radii, its offset and its size. 2.0.100825 puts a field Discord
/// leaves zero between them.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct LayerLayout {
   /// The bytes [`FolderGrid::layer`] reads.
   pub size:   usize,
   pub source: usize,
   /// Where the kind, the first of the [`FIELDS`], sits.
   pub fields: usize,
   pub image:  u16,
}

pub const FIELDS: usize = 9;
/// Returned by value, so a hook needs a buffer of exactly one of these.
pub const MASK_SIZES: [usize; 2] = [0x1B8, 0x1E0];
pub const SOURCE_BYTES: usize = 0x20;
/// A layer is 0x38 bytes on the builds read so far.
pub const LAYER_BYTES: usize = 0x40;
/// Nothing locates an `ElementId`'s size.
pub const ID_BYTES: usize = 0x80;

impl FolderGrid {
   /// The `ElementId` layout a hook with the buffer sizes above reads, from
   /// `fade` where [`Self::id`] is `None`. Win64 gives each of the ten
   /// arguments a slot, System V puts the slide in `xmm0` and three on the
   /// stack, and arm64 uses registers, so a build adding one fails here. The
   /// name adds two to each, spilling arm64's last two to the stack.
   pub fn check(&self, isa: Isa, fade: impl FnOnce() -> Found<ScaleFadeLayout>) -> Found<IdLayout> {
      let name = if self.takes_name { 2 } else { 0 };
      let args = match isa {
         Isa::X86_64 { win64: true } => Some(10 + name),
         Isa::X86_64 { win64: false } => Some(9 + name),
         Isa::Aarch64 if self.takes_name => Some(8 + name),
         Isa::Aarch64 => None,
         Isa::Thumb2 => return Err("no folder grid on Thumb-2".to_owned()),
      };
      if self.args != args {
         return Err(format!(
            "the folder grid reads {:?} arguments, not {args:?}",
            self.args
         ));
      }
      if !MASK_SIZES.contains(&self.mask_size) {
         return Err(format!(
            "the folder mask is {:#x} bytes, not one of {MASK_SIZES:#x?}",
            self.mask_size
         ));
      }
      let layout = &self.layout;
      if layout.source != SOURCE_BYTES
         || layout.size > LAYER_BYTES
         || !(layout.source..=layout.source + 4).contains(&layout.fields)
         || layout.fields + 2 * FIELDS > layout.size
      {
         return Err(format!(
            "a layer is {:#x} bytes from a {:#x} byte source with fields at {:#x}, not up to \
             {LAYER_BYTES:#x} from {SOURCE_BYTES:#x}",
            layout.size, layout.source, layout.fields
         ));
      }
      let id = if let Some(id) = self.id {
         id
      } else {
         let fade = fade()?;
         IdLayout {
            tag_at: fade.element_id_tag_off,
            tag:    fade.element_id_tag,
            key_at: fade.element_id_key,
         }
      };
      for (at, len) in [(id.tag_at, 1), (id.key_at, 8)] {
         if at.checked_add(len).is_none_or(|end| end > ID_BYTES) {
            return Err(format!(
               "an ElementId field at {at:#x} is past {ID_BYTES:#x}"
            ));
         }
      }
      Ok(id)
   }
}

/// A store at an offset from the entry stack pointer.
#[derive(Clone, Copy)]
struct Put {
   at:    isize,
   size:  u8,
   value: Option<u64>,
}

/// The grid is the loader of [`MEDIA_BADGE`] that only the loader of
/// [`rail::FOLDER`] calls, from `GRID_SITES` places. `img_new` is `img(&str)`
/// from [`crate::locate::image::img_builders`].
///
/// 2.0.100825 has the folder load the id and hand it to the grid as a `&str`,
/// in the first call after each load.
pub fn folder_grid(ix: &Index<'_>, img_new: usize) -> Found<FolderGrid> {
   /// How far past a load of the id in the folder its grid call comes.
   const NAME_REACH: usize = 0x80;
   /// The longest outlined stub, in instructions.
   const OUTLINED: usize = 12;
   let folders = rail::loader(ix, rail::FOLDER)?;
   // macOS 2.0.100825 loads the id in an outlined stub, which stands for
   // the calls to it.
   let loads = ix
      .text(MEDIA_BADGE)
      .into_iter()
      .flat_map(|at| ix.loads_of(at..at + 1))
      .flat_map(|(site, _)| {
         match ix.function(site) {
            Some(stub) if ix.outlined(stub.start, OUTLINED).is_some() => {
               ix.call_sites(stub.start)
            },
            _ => vec![site],
         }
      })
      .collect::<Vec<_>>();
   let called_from_folders = |func: usize| {
      ix.func(func).is_ok_and(|func| {
         let sites = func.flat_call_sites();
         sites.len() == GRID_SITES
            && sites
               .iter()
               .all(|&site| ix.function(site).is_some_and(|func| func.start == folders))
      })
   };
   let folder_calls = ix.func(folders)?.calls_at();
   let mut named = loads
      .iter()
      .filter(|&&site| ix.function(site).is_some_and(|func| func.start == folders))
      .map(|&load| {
         folder_calls
            .iter()
            .find(|&&(site, _)| site > load)
            .filter(|&&(site, _)| site - load <= NAME_REACH)
            .map(|&(_, callee)| callee)
      })
      .collect::<Option<Vec<_>>>()
      .unwrap_or_default();
   named.sort_unstable();
   named.dedup();
   named.retain(|&callee| called_from_folders(callee));
   let mut loaders = loads
      .iter()
      .filter_map(|&site| ix.function(site).map(|func| func.start))
      .filter(|&loader| loader != folders && called_from_folders(loader))
      .collect::<Vec<_>>();
   loaders.sort_unstable();
   loaders.dedup();
   let takes_name = !named.is_empty();
   let grids = if takes_name { named } else { loaders };
   let grid = one(
      &format!("the folder grid {folders:#x} calls from {GRID_SITES} places"),
      &grids,
   )?;
   crate::locate::entry_hookable(ix, grid)?;

   let (layer, mut layout) = layer_push(ix, grid)?;
   let (size, mask_size) = push_sizes(ix, layer)?;
   let least = layout.fields + 2 * FIELDS;
   if size < least {
      return Err(format!(
         "{layer:#x} copies {size:#x} bytes of a layer sized at {least:#x} or more"
      ));
   }
   layout.size = size;
   let folder_id = folder_id(ix, folders, grid)?;
   Ok(FolderGrid {
      grid,
      args: crate::locate::stack_arity(ix, &ix.func(grid)?),
      layer,
      mask_size,
      layout,
      source: source_from_str(ix, img_new, layout.source)?,
      folder_id,
      id: (ix.isa != Isa::Aarch64)
         .then(|| id_layout(ix, folder_id))
         .transpose()?,
      takes_name,
   })
}

/// The one call in `grid` taking a frame slot that holds a layer.
fn layer_push(ix: &Index<'_>, grid: usize) -> Found<(usize, LayerLayout)> {
   const RDI: Reg = 7;
   const RSI: Reg = 6;
   const RCX: Reg = 1;
   let isa = ix.isa;
   let (Some(out), Some(this), Some(arg)) = (isa.slot(), isa.slot_arg(0), isa.slot_arg(1)) else {
      return Err("no registers for a layer push".to_owned());
   };
   let steps = ix.func(grid)?.flat_steps();
   let mut puts = Vec::<Put>::new();
   // `(to, from)` of each frame word stored from another frame slot.
   let mut moved = Vec::<(isize, isize)>::new();
   let mut found = Vec::new();
   flow::walk(isa, &steps, |_, step, regs| {
      let val = |reg: Reg| regs[usize::from(reg)];
      match step.op {
         Op::Store {
            value,
            base,
            offset,
            size,
         } => {
            if let Val::Stack(at) = val(base) {
               puts.push(Put {
                  at: at + offset,
                  size,
                  value: known(value, regs),
               });
               if let Value::Reg(reg) = value
                  && let Val::Spilled { slot, bias: 0 } = val(reg)
               {
                  moved.push((at + offset, slot));
               }
            }
         },
         Op::StorePair {
            values,
            base,
            offset,
            size,
         } => {
            if let Val::Stack(at) = val(base) {
               for (reg, past) in values.into_iter().zip([0, isize::from(size)]) {
                  puts.push(Put {
                     at: at + offset + past,
                     size,
                     value: known(Value::Reg(reg), regs),
                  });
               }
            }
         },
         Op::Call(callee) => {
            if let (Val::Stack(_), Val::Stack(_), Val::Stack(slot)) =
               (val(out), val(this), val(arg))
            {
               let mut layouts = layer_layouts(&puts, slot);
               if layouts.is_empty()
                  && let Some(from) = built_at(&moved, slot)
               {
                  layouts = layer_layouts(&puts, from);
               }
               if !layouts.is_empty() {
                  found.push((callee, layouts));
               }
            }
            puts.clear();
            moved.clear();
         },
         _ if flow::calls(step) => {
            puts.clear();
            moved.clear();
         },
         // macOS x86 2.0.100825 copies the layer it built into the slot it
         // pushes with a `rep movsb`.
         _ if crate::locate::rep_movsb(ix, step) => {
            if let (Val::Stack(to), Val::Stack(from), Val::Imm(len)) =
               (val(RDI), val(RSI), val(RCX))
            {
               let words = usize::try_from(len).map_or(0, |len| len.min(LAYER_BYTES) / 8);
               moved.extend(
                  (0..)
                     .step_by(8)
                     .take(words)
                     .map(|past: isize| (to + past, from + past)),
               );
            }
         },
         _ => {},
      }
   });
   match &found[..] {
      [(push, layouts)] => {
         Ok((
            *push,
            one(&format!("the layer layout {grid:#x} pushes"), layouts)?,
         ))
      },
      _ => {
         Err(format!(
            "{grid:#x} pushes {} layers built in its frame",
            found.len()
         ))
      },
   }
}

/// Where the layer pushed from `slot` was built, when every word moved into
/// it came from the same distance away. Some builds fill the layer in one
/// frame slot and move it field by field into the one they push.
fn built_at(moved: &[(isize, isize)], slot: isize) -> Option<isize> {
   let end = slot.checked_add_unsigned(LAYER_BYTES)?;
   let mut deltas = moved
      .iter()
      .filter(|&&(to, _)| (slot..end).contains(&to))
      .map(|&(to, from)| to - from);
   let delta = deltas.next()?;
   deltas.all(|other| other == delta).then_some(slot - delta)
}

/// A field holds the last store touching it only when that store covers
/// exactly it, since the walk does not rebuild a wider or shifted one. The
/// radii and offset need only be written, which 2.0.100825 does for the four
/// radii at once.
fn layer_layouts(puts: &[Put], slot: isize) -> Vec<LayerLayout> {
   let last = |offset: isize, size: u8| {
      let (start, end) = (slot + offset, slot + offset + isize::from(size));
      puts
         .iter()
         .rev()
         .find(|put| put.at < end && start < put.at + isize::from(put.size))
         .map(|put| (put, start, end))
   };
   let at = |offset: isize, size: u8| {
      last(offset, size)
         .filter(|&(put, start, _)| put.at == start && put.size == size)
         .map(|(put, ..)| put)
   };
   let covered = |offset: isize| {
      last(offset, 2)
         .is_some_and(|(put, start, end)| put.at <= start && end <= put.at + isize::from(put.size))
   };
   (8..=MAX_SOURCE)
      .step_by(8)
      .flat_map(|source| [(source, source), (source, source + 4)])
      .filter_map(|(source, fields)| {
         let image = u16::try_from(at(fields, 2)?.value?).ok()?;
         if !(1..=6).all(|field| covered(fields + 2 * field)) {
            return None;
         }
         let extent = at(fields + 14, 4)?.value?;
         let (width, height) = (extent & 0xFFFF, extent >> 16);
         if width != height || width == 0 {
            return None;
         }
         Some(LayerLayout {
            size: 0,
            source: usize::try_from(source).ok()?,
            fields: usize::try_from(fields).ok()?,
            image,
         })
      })
      .collect()
}

/// The bytes of a layer `push` reads, and the constant length of its one copy
/// of `self` into the return slot, the `BlobMask`'s size.
fn push_sizes(ix: &Index<'_>, push: usize) -> Found<(usize, usize)> {
   let isa = ix.isa;
   let (Some(out), Some(this), Some(layer)) = (isa.slot(), isa.slot_arg(0), isa.slot_arg(1)) else {
      return Err("no registers for a layer push".to_owned());
   };
   let (Some(dst), Some(src), Some(len)) = (isa.arg(0), isa.arg(1), isa.arg(2)) else {
      return Err("no registers for a copy".to_owned());
   };
   let func = ix.func(push)?;
   let steps = func.steps();
   let read = reach(isa, &steps, layer, false)
      .ok_or_else(|| format!("{push:#x} reads no layer, or before it"))?;
   let calls_out = |step: &Step| {
      flow::calls(step)
         || matches!(step.op, Op::Jump(target) if !(func.start..func.end).contains(&target))
   };
   let carries = |entry: Reg, arg: Reg| {
      let mut carried = Vec::with_capacity(steps.len());
      flow::follow(isa, &steps, entry, |step, holds| {
         carried.push(calls_out(step) && holds(arg));
      });
      carried
   };
   let copies = carries(out, dst)
      .into_iter()
      .zip(carries(this, src))
      .map(|(into_slot, from_self)| into_slot && from_self)
      .collect::<Vec<_>>();
   let mut lengths = Vec::new();
   flow::walk(isa, &steps, |index, _, regs| {
      if copies.get(index) == Some(&true) {
         lengths.push(match regs[usize::from(len)] {
            Val::Imm(value) => usize::try_from(value).ok(),
            _ => None,
         });
      }
   });
   let mask = one(&format!("the copy of self {push:#x} returns"), &lengths)?
      .ok_or_else(|| format!("{push:#x} copies self by no constant length"))?;
   Ok((read, mask))
}

/// The one call `img(&str)` hands its string and a frame slot that writes
/// `bytes` through the slot. x86-64 also passes the string to the element
/// state's constructor, which writes another size.
fn source_from_str(ix: &Index<'_>, img_new: usize, bytes: usize) -> Found<usize> {
   let isa = ix.isa;
   let (Some(out), Some(ptr), Some(len)) = (isa.slot(), isa.slot_arg(0), isa.slot_arg(1)) else {
      return Err("no registers for a string".to_owned());
   };
   let steps = ix.func(img_new)?.flat_steps();
   let takes = |reg: Reg| {
      let mut sites = Vec::new();
      let mut index = 0;
      flow::follow(isa, &steps, reg, |step, holds| {
         if matches!(step.op, Op::Call(_)) && holds(reg) {
            sites.push(index);
         }
         index += 1;
      });
      sites
   };
   let lens = takes(len);
   let strings = takes(ptr)
      .into_iter()
      .filter(|site| lens.contains(site))
      .collect::<Vec<_>>();
   let mut sized = Vec::new();
   flow::walk(isa, &steps, |index, step, regs| {
      if let Op::Call(callee) = step.op
         && strings.contains(&index)
         && matches!(regs[usize::from(out)], Val::Stack(_))
         && ix
            .func(callee)
            .is_ok_and(|func| reach(isa, &func.steps(), out, true) == Some(bytes))
      {
         sized.push(callee);
      }
   });
   sized.sort_unstable();
   sized.dedup();
   one(
      &format!(
         "the source {img_new:#x} builds, of {} calls taking its string",
         strings.len()
      ),
      &sized,
   )
}

/// How far loads, or stores when `stores`, reach past `reg`. `None` when one
/// reaches before it.
fn reach(isa: Isa, steps: &[Step], reg: Reg, stores: bool) -> Option<usize> {
   let mut end = 0;
   let mut before = false;
   flow::follow(isa, steps, reg, |step, holds| {
      let (store, base, offset, bytes) = match step.op {
         Op::Load {
            base, offset, size, ..
         } => (false, base, offset, isize::from(size)),
         Op::Store {
            base, offset, size, ..
         } => (true, base, offset, isize::from(size)),
         Op::LoadPair {
            base, offset, size, ..
         } => (false, base, offset, 2 * isize::from(size)),
         Op::StorePair {
            base, offset, size, ..
         } => (true, base, offset, 2 * isize::from(size)),
         _ => return,
      };
      if store == stores && holds(base) {
         before |= offset < 0;
         end = end.max(offset + bytes);
      }
   });
   usize::try_from(end).ok().filter(|&end| !before && end > 0)
}

/// The call in `folders` building the grid's id from [`FOLDER`].
fn folder_id(ix: &Index<'_>, folders: usize, grid: usize) -> Found<usize> {
   let isa = ix.isa;
   let (Some(out), Some(ptr), Some(len)) = (isa.slot(), isa.slot_arg(0), isa.slot_arg(1)) else {
      return Err("no registers for an element id".to_owned());
   };
   let name = |at: usize| ix.image.read(at, FOLDER.len()) == Some(FOLDER);
   let steps = ix.func(folders)?.flat_steps();
   let mut built = Vec::new();
   let mut named = Vec::new();
   flow::walk(isa, &steps, |_, step, regs| {
      let Op::Call(callee) = step.op else {
         return;
      };
      let val = |reg: Reg| regs[usize::from(reg)];
      match (val(out), val(ptr), val(len)) {
         (Val::Stack(slot), Val::Addr(at), Val::Imm(n)) if n == FOLDER.len() as u64 && name(at) => {
            built.push((callee, slot));
         },
         (_, Val::Stack(id), _) if callee == grid => named.push(id),
         _ => {},
      }
   });
   let mut ctors = built
      .iter()
      .filter(|&&(_, slot)| named.contains(&slot))
      .map(|&(callee, _)| callee)
      .collect::<Vec<_>>();
   ctors.sort_unstable();
   ctors.dedup();
   one("the folder id the grid is named with", &ctors)
}

/// The tag is the one constant byte `ctor` writes through its slot, and the
/// key the one word stored straight from a call's return, the hash.
fn id_layout(ix: &Index<'_>, ctor: usize) -> Found<IdLayout> {
   let isa = ix.isa;
   let slot = isa.slot().ok_or("no return slot register")?;
   let ret = isa.ret();
   let steps = ix.func(ctor)?.flat_steps();
   let mut through = Vec::new();
   let mut index = 0;
   flow::follow(isa, &steps, slot, |step, holds| {
      if let Op::Store { base, .. } = step.op
         && holds(base)
      {
         through.push(index);
      }
      index += 1;
   });
   let mut tags = Vec::new();
   let mut keys = Vec::new();
   let mut returned = false;
   flow::walk(isa, &steps, |index, step, regs| {
      if let Op::Store {
         value,
         offset,
         size,
         ..
      } = step.op
         && through.contains(&index)
      {
         match (value, size, known(value, regs)) {
            (_, 1, Some(tag)) => tags.push((offset, tag)),
            (Value::Reg(reg), 8, None) if reg == ret && returned => keys.push(offset),
            _ => {},
         }
      }
      returned = flow::calls(step) || returned && step.writes & 1 << ret == 0;
   });
   let (tag_at, tag) = one(&format!("the ElementId tag {ctor:#x} writes"), &tags)?;
   let key_at = one(&format!("the ElementId hash {ctor:#x} writes"), &keys)?;
   Ok(IdLayout {
      tag_at: usize::try_from(tag_at)
         .map_err(|_| format!("{ctor:#x} writes a tag before its slot"))?,
      tag:    u8::try_from(tag).map_err(|_| format!("{ctor:#x} writes tag {tag:#x}"))?,
      key_at: usize::try_from(key_at)
         .map_err(|_| format!("{ctor:#x} writes a hash before its slot"))?,
   })
}

fn known(value: Value, regs: &Regs) -> Option<u64> {
   match value {
      Value::Imm(value) => Some(value),
      Value::Reg(reg) => {
         match regs[usize::from(reg)] {
            Val::Imm(value) => Some(value),
            _ => None,
         }
      },
   }
}

#[cfg(test)]
mod tests {
   use super::{
      Put,
      layer_layouts,
   };

   const SLOT: isize = -0x100;

   fn layer() -> Vec<Put> {
      let put = |at: isize, size: u8, value: u64| {
         Put {
            at: SLOT + at,
            size,
            value: Some(value),
         }
      };
      let mut puts = vec![put(0x20, 2, 1)];
      puts.extend((0x22..0x2E).step_by(2).map(|at| put(at, 2, 0)));
      puts.push(put(0x2E, 4, 0x0013_0013));
      puts
   }

   #[test]
   fn a_field_holds_the_last_store_covering_exactly_it() {
      let mut puts = layer();
      puts.push(Put {
         at:    SLOT + 0x38,
         size:  8,
         value: None,
      });
      puts.push(Put {
         at:    SLOT + 0x2E,
         size:  4,
         value: Some(0x0030_0030),
      });
      let layouts = layer_layouts(&puts, SLOT);
      assert_eq!(layouts.len(), 1);
      assert_eq!(layouts[0].source, 0x20);
      assert_eq!(layouts[0].fields, 0x20);
   }

   #[test]
   fn radii_stored_at_once_after_a_gap_still_read() {
      let put = |at: isize, size: u8, value: Option<u64>| {
         Put {
            at: SLOT + at,
            size,
            value,
         }
      };
      let puts = [
         put(0x24, 2, Some(1)),
         put(0x26, 8, None),
         put(0x2E, 2, None),
         put(0x30, 2, None),
         put(0x32, 4, Some(0x0013_0013)),
      ];
      let layouts = layer_layouts(&puts, SLOT);
      assert_eq!(layouts.len(), 1);
      assert_eq!((layouts[0].source, layouts[0].fields), (0x20, 0x24));
   }

   #[test]
   fn a_later_store_overlapping_a_field_rejects_the_layer() {
      let mut puts = layer();
      puts.push(Put {
         at:    SLOT + 0x30,
         size:  2,
         value: Some(0),
      });
      assert!(layer_layouts(&puts, SLOT).is_empty());
   }
}
