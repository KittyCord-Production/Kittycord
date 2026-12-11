//! Struct layouts from the AIR bitcode (Metal's LLVM IR) in a metallib.
//!
//! macOS builds from 2498 precompile GPUI's shaders instead of carrying their
//! Metal source. AIR describes each struct a shader takes as an
//! `air.struct_type_info` node listing every field as `(offset, size, array
//! length, type name, field name, ...)`, so the offsets are read from the
//! bitcode's module-level metadata.

use std::collections::HashMap;

use phoenix_hook::image::Image;

/// The bitcode wrapper opening each module: magic, version, offset and size
/// of the bitcode, CPU type.
const WRAPPER: [u8; 4] = [0xDE, 0xC0, 0x17, 0x0B];
const MAGIC: [u8; 4] = *b"BC\xC0\xDE";
/// Real shader modules are tens of KB.
const LARGEST: usize = 0x10_0000;

const BLOCKINFO: u64 = 0;
const MODULE: u64 = 8;
const CONSTANTS: u64 = 11;
const METADATA: u64 = 15;

/// Whether some AIR module in `image` describes a struct whose fields are
/// exactly `fields`, `(name, offset)` in order.
pub fn reflects(image: &Image<'_>, fields: &[(&[u8], u32)]) -> bool {
   image.find_data(&WRAPPER).into_iter().any(|at| {
      let word = |n: usize| {
         image
            .read(at + 4 * n, 4)
            .and_then(|bytes| Some(u32::from_le_bytes(bytes.try_into().ok()?)))
            .and_then(|word| usize::try_from(word).ok())
      };
      let (Some(offset), Some(size)) = (word(2), word(3)) else {
         return false;
      };
      size <= LARGEST
         && image
            .read(at + offset, size)
            .and_then(Module::parse)
            .is_some_and(|module| module.has_struct(fields))
   })
}

#[derive(Clone)]
enum Md {
   Str(Vec<u8>),
   Int(Option<i64>),
   Node(Vec<u64>),
   Other,
}

#[derive(Default)]
struct Module {
   /// Module-level values, `Some` for integer constants.
   values: Vec<Option<i64>>,
   md:     Vec<Md>,
}

impl Module {
   fn parse(bitcode: &[u8]) -> Option<Self> {
      let mut bits = Bits {
         data: bitcode.strip_prefix(&MAGIC)?,
         pos:  0,
      };
      let mut module = Self::default();
      let mut infos = HashMap::new();
      while bits.pos + 32 <= bits.data.len() * 8 {
         // Top-level entries are blocks, two-bit abbreviation ids.
         if bits.fixed(2)? != 1 {
            return None;
         }
         module.block(&mut bits, &mut infos)?;
      }
      Some(module)
   }

   /// The block whose `ENTER_SUBBLOCK` was just read.
   fn block(&mut self, bits: &mut Bits<'_>, infos: &mut HashMap<u64, Vec<Abbrev>>) -> Option<()> {
      let id = bits.vbr(8)?;
      let width = u32::try_from(bits.vbr(4)?).ok()?;
      bits.align();
      let words = usize::try_from(bits.fixed(32)?).ok()?;
      if !matches!(id, BLOCKINFO | MODULE | CONSTANTS | METADATA) {
         bits.pos += words * 32;
         return Some(());
      }
      let mut abbrevs = infos.get(&id).cloned().unwrap_or_default();
      let mut info_of = None;
      loop {
         match bits.fixed(width)? {
            0 => {
               bits.align();
               return Some(());
            },
            1 => self.block(bits, infos)?,
            2 => {
               let abbrev = Abbrev::read(bits)?;
               match info_of {
                  Some(of) if id == BLOCKINFO => infos.entry(of).or_default().push(abbrev),
                  _ => abbrevs.push(abbrev),
               }
            },
            abbrev => {
               let (code, ops, blob) = if abbrev == 3 {
                  let code = bits.vbr(6)?;
                  let count = bits.vbr(6)?;
                  let ops = (0..count)
                     .map(|_| bits.vbr(6))
                     .collect::<Option<Vec<_>>>()?;
                  (code, ops, None)
               } else {
                  let at = usize::try_from(abbrev - 4).ok()?;
                  abbrevs.get(at)?.record(bits)?
               };
               match id {
                  // `SETBID`
                  BLOCKINFO if code == 1 => info_of = ops.first().copied(),
                  MODULE => self.module_record(code),
                  CONSTANTS => self.constant(code, &ops),
                  METADATA => self.metadata(code, &ops, blob)?,
                  _ => {},
               }
            },
         }
      }
   }

   /// Global variables, functions, aliases and ifuncs number the values
   /// before the module's constants.
   fn module_record(&mut self, code: u64) {
      if matches!(code, 7 | 8 | 9 | 14 | 15) {
         self.values.push(None);
      }
   }

   fn constant(&mut self, code: u64, ops: &[u64]) {
      let value = match (code, ops) {
         // `SETTYPE`
         (1, _) => return,
         // `NULL`
         (2, _) => Some(0),
         // `INTEGER`, sign in the low bit.
         (4, &[raw, ..]) => {
            let magnitude = (raw >> 1).cast_signed();
            Some(if raw & 1 == 0 { magnitude } else { -magnitude })
         },
         _ => None,
      };
      self.values.push(value);
   }

   fn metadata(&mut self, code: u64, ops: &[u64], blob: Option<&[u8]>) -> Option<()> {
      match code {
         // `STRINGS`: a count, where the characters start in the blob, and
         // before them each string's length as a vbr6.
         35 => {
            let (&[count, chars, ..], Some(blob)) = (ops, blob) else {
               return None;
            };
            let mut lengths = Bits {
               data: blob,
               pos:  0,
            };
            let mut at = usize::try_from(chars).ok()?;
            for _ in 0..count {
               let len = usize::try_from(lengths.vbr(6)?).ok()?;
               self.md.push(Md::Str(blob.get(at..at + len)?.to_vec()));
               at += len;
            }
         },
         // `STRING_OLD`
         1 => {
            let text = ops
               .iter()
               .map(|&op| u8::try_from(op).ok())
               .collect::<Option<_>>()?;
            self.md.push(Md::Str(text));
         },
         // `VALUE`: a type and a value id.
         2 => {
            let value = ops
               .get(1)
               .and_then(|&id| self.values.get(usize::try_from(id).ok()?).copied())
               .flatten();
            self.md.push(Md::Int(value));
         },
         // `NODE` and `DISTINCT_NODE`, operands one past their ids.
         3 | 5 => self.md.push(Md::Node(ops.to_vec())),
         // Names, kinds, named nodes, attachments and the index define no
         // metadata.
         4 | 6 | 10 | 11 | 36 | 38 | 39 => {},
         _ => self.md.push(Md::Other),
      }
      Some(())
   }

   /// Whether a node lists exactly `fields` as `(offset, size, array length,
   /// type, name)` groups.
   fn has_struct(&self, fields: &[(&[u8], u32)]) -> bool {
      let get = |op: u64| {
         op.checked_sub(1)
            .and_then(|id| self.md.get(usize::try_from(id).ok()?))
      };
      self.md.iter().any(|md| {
         let Md::Node(ops) = md else {
            return false;
         };
         let ops = ops.iter().map(|&op| get(op)).collect::<Vec<_>>();
         let found = ops
            .windows(5)
            .filter_map(|group| {
               let [
                  Some(Md::Int(Some(offset))),
                  Some(Md::Int(_)),
                  Some(Md::Int(_)),
                  Some(Md::Str(_)),
                  Some(Md::Str(name)),
               ] = group
               else {
                  return None;
               };
               Some((name.as_slice(), u32::try_from(*offset).ok()?))
            })
            .collect::<Vec<_>>();
         found == fields
      })
   }
}

/// A record's code, its other operands and its blob.
type Record<'a> = (u64, Vec<u64>, Option<&'a [u8]>);

#[derive(Clone, Copy)]
enum Operand {
   Literal(u64),
   Fixed(u32),
   Vbr(u32),
   Array,
   Char6,
   Blob,
}

#[derive(Clone)]
struct Abbrev(Vec<Operand>);

impl Abbrev {
   fn read(bits: &mut Bits<'_>) -> Option<Self> {
      let count = bits.vbr(5)?;
      let mut ops = Vec::new();
      for _ in 0..count {
         let op = if bits.fixed(1)? == 1 {
            Operand::Literal(bits.vbr(8)?)
         } else {
            match bits.fixed(3)? {
               1 => Operand::Fixed(u32::try_from(bits.vbr(5)?).ok()?),
               2 => Operand::Vbr(u32::try_from(bits.vbr(5)?).ok()?),
               3 => Operand::Array,
               4 => Operand::Char6,
               5 => Operand::Blob,
               _ => return None,
            }
         };
         ops.push(op);
      }
      Some(Self(ops))
   }

   fn record<'a>(&self, bits: &mut Bits<'a>) -> Option<Record<'a>> {
      let mut values = Vec::new();
      let mut blob = None;
      let mut ops = self.0.iter();
      while let Some(&op) = ops.next() {
         match op {
            Operand::Array => {
               let element = *ops.next()?;
               for _ in 0..bits.vbr(6)? {
                  values.push(bits.scalar(element)?);
               }
            },
            Operand::Blob => {
               let len = usize::try_from(bits.vbr(6)?).ok()?;
               bits.align();
               let start = bits.pos / 8;
               blob = Some(bits.data.get(start..start + len)?);
               bits.pos += len * 8;
               bits.align();
            },
            scalar => values.push(bits.scalar(scalar)?),
         }
      }
      let (&code, rest) = values.split_first()?;
      Some((code, rest.to_vec(), blob))
   }
}

/// LLVM's bitstream, read from the low bit of each byte up.
struct Bits<'a> {
   data: &'a [u8],
   pos:  usize,
}

impl Bits<'_> {
   fn fixed(&mut self, width: u32) -> Option<u64> {
      if width > 64 {
         return None;
      }
      let mut value = 0;
      let mut done = 0;
      while done < width {
         let byte = *self.data.get(self.pos / 8)?;
         let shift = u32::try_from(self.pos % 8).ok()?;
         let take = (8 - shift).min(width - done);
         let piece = u64::from(byte >> shift) & ((1 << take) - 1);
         value |= piece << done;
         done += take;
         self.pos += take as usize;
      }
      Some(value)
   }

   fn vbr(&mut self, width: u32) -> Option<u64> {
      if !(2..=32).contains(&width) {
         return None;
      }
      let high = 1 << (width - 1);
      let mut value = 0;
      let mut shift = 0;
      loop {
         let piece = self.fixed(width)?;
         value |= (piece & (high - 1)).checked_shl(shift)?;
         if piece & high == 0 {
            return Some(value);
         }
         shift += width - 1;
         if shift >= 64 {
            return None;
         }
      }
   }

   fn scalar(&mut self, op: Operand) -> Option<u64> {
      match op {
         Operand::Literal(value) => Some(value),
         Operand::Fixed(width) => self.fixed(width),
         Operand::Vbr(width) => self.vbr(width),
         Operand::Char6 => self.fixed(6),
         Operand::Array | Operand::Blob => None,
      }
   }

   const fn align(&mut self) {
      self.pos = self.pos.next_multiple_of(32);
   }
}
