//! One query interface over every Discord binary.
//!
//! Desktop Phoenix on Windows, Linux and macOS is one Rust tree, and so are
//! the Android and iOS hosts. A locator written against what that source
//! forces into the binary (string literals, panic [`Location`]s, tracing
//! callsites, the call graph) then runs on every build of the family, and only
//! the last step, reading an offset or immediate out of an instruction, sees
//! the ISA, through [`Op`].
//!
//! [`Index`] decodes every function once on all cores and keeps two sorted
//! reference tables, calls and address loads, so each query is a binary
//! search.

pub mod flow;
pub mod op;
pub(crate) mod thumb;

use std::{
   borrow::Cow,
   marker::PhantomData,
   ops::Range,
   sync::OnceLock,
};

use phoenix_hook::{
   arm64::Insn,
   image::Image,
   sorted,
};

pub use crate::index::op::{
   Isa,
   Native,
   Op,
   Reg,
   Step,
   Value,
};
use crate::{
   Found,
   one,
   registry::GatewayRegistry,
};

/// How far before a match a string literal can start. Rust merges literals
/// into one blob, so code loads the start of the literal, not the match.
pub(crate) const LITERAL_REACH: usize = 512;

/// The longest `&str` the string table records.
const MAX_STR: usize = 4096;

/// `(target << 32 | site)` as offsets from the image base, sorted. Borrowed
/// only from [`Parts`], which live for good.
struct Refs(Cow<'static, [u64]>);

struct Tables {
   calls: Refs,
   addrs: Refs,
}

/// A `&'static str` stored in data: the slot holding its pointer, and the
/// bytes it points at.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct StrSlot {
   pub slot: usize,
   pub ptr:  usize,
   pub len:  usize,
}

/// Bumped when [`Parts`] or what its arrays hold changes.
pub const PARTS_VERSION: u32 = 1;

/// An [`Index`]'s tables as plain arrays, which cross between two copies of
/// this crate built apart (Sunbird's and a native plugin library's) in one
/// process. Addresses are absolute.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Parts {
   /// [`PARTS_VERSION`]. Nothing else is read when it differs.
   pub version:       u32,
   /// The image's lowest address, which the references are offsets from.
   pub base:          usize,
   /// `[start, end)` of every function, sorted.
   pub functions:     *const [usize; 2],
   pub functions_len: usize,
   /// Calls as `(target << 32 | site)` offsets from `base`, sorted.
   pub calls:         *const u64,
   pub calls_len:     usize,
   /// Address loads, laid out as `calls`.
   pub addrs:         *const u64,
   pub addrs_len:     usize,
   /// Every stored `&str`, sorted by `ptr`.
   pub strs:          *const StrSlot,
   pub strs_len:      usize,
}

/// The [`Parts`] of an index, valid while this lives.
pub struct Shared<'ix> {
   _spans: Vec<[usize; 2]>,
   parts:  Parts,
   _index: PhantomData<&'ix ()>,
}

impl Shared<'_> {
   #[must_use]
   pub const fn parts(&self) -> &Parts {
      &self.parts
   }
}

pub struct Index<'img> {
   pub image: &'img Image<'img>,
   pub isa:   Isa,
   functions: Vec<(usize, usize)>,
   base:      usize,
   tables:    OnceLock<Tables>,
   strs:      OnceLock<Cow<'static, [StrSlot]>>,
   registry:  OnceLock<Found<GatewayRegistry>>,
}

impl<'img> Index<'img> {
   /// The steps of the arm64 outlined stub at `target`, through its closing
   /// `b T` or `ret`, or `None` when `target` is a function of its own. Mach-O
   /// stubs are functions of at most `most` instructions. ELF builds have no
   /// function starts, outline up to 12 instructions, and reach stubs past the
   /// 128 MB `bl` range through a one-instruction linker veneer.
   pub(crate) fn outlined(&self, target: usize, most: usize) -> Option<Vec<Step>> {
      const LONGEST: usize = 48;
      if self.isa != Isa::Aarch64 {
         return None;
      }
      if self.image.function_starts.is_none() {
         return self.outlined_elf(target, true);
      }
      let callee = self.function(target)?;
      if callee.size() > LONGEST * 4 {
         return None;
      }
      let mut steps = op::decode(self.image, self.isa, target, callee.end);
      let end = steps
         .iter()
         .position(|step| matches!(step.op, Op::Jump(_) | Op::Ret | Op::Call(_) | Op::Branch(_)))?;
      if !matches!(steps[end].op, Op::Jump(_) | Op::Ret) {
         return None;
      }
      steps.truncate(end + 1);
      // The outliner never moves the frame pointer, so a leaf setting `x29` is
      // a function of its own.
      if steps
         .iter()
         .any(|step| step.op == Op::Move { dst: 29, src: 31 })
      {
         return None;
      }
      if callee.size() > most * 4 && !borrows_frame(&steps) {
         return None;
      }
      // Mach-O images past 128 MB reach a stub through a lone `b` branch
      // island.
      if let [
         Step {
            op: Op::Jump(tail), ..
         },
      ] = steps[..]
         && tail != target
         && let Some(stub) = self.outlined(tail, most)
      {
         return Some(stub);
      }
      Some(steps)
   }

   /// The body of the x86-64 Mach-O leaf at `target`, without its frame
   /// pointer prologue and epilogue, through its `ret`. The leaf touches only
   /// registers and memory through them: no stack, calls or branches. macOS
   /// x86-64 builds since 2.0.101557 keep small constructors and setters like
   /// these as functions of their own.
   #[cfg(desktop_locators)]
   pub(crate) fn x86_leaf(&self, target: usize) -> Option<Vec<Step>> {
      use iced_x86::{
         Decoder,
         DecoderOptions,
         Mnemonic,
         OpKind,
         Register,
      };
      const LONGEST: usize = 32;
      if !matches!(self.isa, Isa::X86_64 { .. }) || self.image.function_starts.is_none() {
         return None;
      }
      let callee = self.function(target)?;
      let steps = op::decode(self.image, self.isa, target, callee.end);
      let end = steps.iter().position(|step| step.op == Op::Ret)?;
      let [push, frame, body @ .., pop, ret] = &steps[..=end] else {
         return None;
      };
      let frame_reg = |reg: Register| matches!(reg.full_register(), Register::RBP | Register::RSP);
      let touches_frame = |step: &Step| {
         let Some(code) = self.image.read(step.at, usize::from(step.len)) else {
            return true;
         };
         let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
         (0..insn.op_count()).any(|operand| {
            match insn.op_kind(operand) {
               OpKind::Register => frame_reg(insn.op_register(operand)),
               OpKind::Memory => {
                  frame_reg(insn.memory_base()) || frame_reg(insn.memory_index())
               },
               _ => false,
            }
         })
      };
      let plain = body.len() <= LONGEST
         && matches!(push.native, Native::X86(Mnemonic::Push))
         && frame.op == (Op::Move { dst: 5, src: 4 })
         && matches!(pop.native, Native::X86(Mnemonic::Pop))
         && body.iter().all(|step| {
            !matches!(step.op, Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Ret)
               && !matches!(step.native, Native::X86(Mnemonic::Call | Mnemonic::Jmp))
               && !touches_frame(step)
         });
      plain.then(|| body.iter().chain([ret]).copied().collect())
   }

   #[cfg(not(desktop_locators))]
   #[allow(clippy::unused_self, reason = "x86-64 leaves exist only in desktop builds")]
   pub(crate) const fn x86_leaf(&self, _target: usize) -> Option<Vec<Step>> {
      None
   }

   fn outlined_elf(&self, target: usize, veneer: bool) -> Option<Vec<Step>> {
      const MOST: usize = 12;
      // A jump inside the function `target` sits in is a branch of its own
      // body, not a stub's tail.
      let inner = |tail: usize| {
         self
            .function(target)
            .is_some_and(|func| (func.start..func.end).contains(&tail))
      };
      let mut steps = Vec::new();
      for step in op::decode_head(self.image, self.isa, target, target + MOST * 4, MOST) {
         // `br` ends a stub like `b`, and `blr` calls out like `bl`; both are
         // `Op::Other`.
         match step.native {
            op::Native::Arm64(Insn::Br { .. }) => {
               steps.push(step);
               return Some(steps);
            },
            op::Native::Arm64(Insn::Blr { .. }) => return None,
            _ => {},
         }
         match step.op {
            Op::Jump(tail) if inner(tail) => return None,
            Op::Jump(tail) if steps.is_empty() && veneer && tail != target => {
               return self.outlined_elf(tail, false).or_else(|| Some(vec![step]));
            },
            Op::Jump(_) | Op::Ret => {
               steps.push(step);
               return Some(steps);
            },
            Op::Call(_) | Op::Branch(_) => return None,
            // Linux saves d8-d15 through a stub that moves `sp` and no general
            // register.
            _ if step.writeback.is_some()
               && !(step.op == Op::Other
                  && step.writes == 0
                  && matches!(step.writeback, Some((31, _)))) =>
            {
               return None;
            },
            _ => steps.push(step),
         }
      }
      None
   }

   #[must_use]
   pub fn new(image: &'img Image<'img>, isa: Isa) -> Self {
      let base = image
         .segments
         .iter()
         .map(|segment| segment.addr)
         .min()
         .unwrap_or(0);
      let mut index = Self {
         image,
         isa,
         functions: image.functions(),
         base,
         tables: OnceLock::new(),
         strs: OnceLock::new(),
         registry: OnceLock::new(),
      };
      index.add_leaves();
      index
   }

   /// Win64 leaf functions need no unwind data, so `.pdata` leaves them out.
   /// A call target outside every listed function starts one, which ends at
   /// the next listed start.
   fn add_leaves(&mut self) {
      let tables = self.build_tables(&self.functions);
      let unlisted = self.unlisted_calls();
      let calls = if unlisted.is_empty() {
         Cow::Borrowed(&tables.calls.0[..])
      } else {
         Cow::Owned(sorted::join(vec![tables.calls.0.to_vec(), unlisted]))
      };
      // The calls are sorted by target, so one walk along the sorted functions
      // finds each target's function.
      let (mut leaves, mut splits, mut listed, mut previous) = (Vec::new(), Vec::new(), 0, None);
      for r in calls.iter() {
         let target = self.base + (r >> 32) as usize;
         if previous.replace(target) == Some(target) {
            continue;
         }
         while self
            .functions
            .get(listed)
            .is_some_and(|&(start, _)| start <= target)
         {
            listed += 1;
         }
         let inside = listed
            .checked_sub(1)
            .filter(|&last| target < self.functions[last].1);
         match inside {
            None if self.image.is_code(target) => leaves.push(target),
            Some(last) if self.functions[last].0 != target && self.thumb_prologue(target) => {
               splits.push(target);
            },
            _ => {},
         }
      }
      self.split_at(&splits);
      let mut added = Vec::with_capacity(leaves.len());
      for (at, &start) in leaves.iter().enumerate() {
         let next_listed = self.functions[self
            .functions
            .partition_point(|&(listed, _)| listed <= start)..]
            .first()
            .map_or(usize::MAX, |&(listed, _)| listed);
         let next_leaf = leaves.get(at + 1).copied().unwrap_or(usize::MAX);
         let segment_end = self
            .image
            .segments
            .iter()
            .find(|segment| segment.executable && segment.contains(start))
            .map_or(start, |segment| segment.addr + segment.bytes.len());
         let end = next_listed.min(next_leaf).min(segment_end);
         if end > start {
            added.push((start, end));
         }
      }
      if added.is_empty() {
         drop(self.tables.set(tables));
         return;
      }
      let more = self.build_tables(&added);
      let tables = Tables {
         calls: Refs(Cow::Owned(sorted::join(vec![
            tables.calls.0.into_owned(),
            more.calls.0.into_owned(),
         ]))),
         addrs: Refs(Cow::Owned(sorted::join(vec![
            tables.addrs.0.into_owned(),
            more.addrs.0.into_owned(),
         ]))),
      };
      self.functions.extend(added);
      self.functions.sort_unstable();
      drop(self.tables.set(tables));
   }

   /// The direct calls, packed like [`Tables::calls`], made from arm64 code
   /// between the functions `.eh_frame_hdr` lists. Android builds since 359206
   /// keep FDEs only for the C++ that unwinds, so most of the Rust code sits
   /// there, and the functions it calls start leaves of their own.
   fn unlisted_calls(&self) -> Vec<u64> {
      // Gaps split into pieces so the decode spreads over threads; arm64 code
      // is fixed width, so a piece always starts on an instruction.
      const PIECE: usize = 1 << 16;
      if self.isa != Isa::Aarch64
         || self.image.eh_frame_hdr.is_none()
         || self.image.function_starts.is_some()
         || self.image.pdata.is_some()
      {
         return Vec::new();
      }
      let pieces = self
         .functions
         .windows(2)
         .flat_map(|pair| {
            let (from, to) = (pair[0].1.next_multiple_of(4), pair[1].0);
            (from..to)
               .step_by(PIECE)
               .map(move |at| (at, (at + PIECE).min(to)))
         })
         .collect::<Vec<_>>();
      let base = self.base;
      let found = across(&pieces, |part| {
         let (mut calls, mut steps) = (Vec::new(), Vec::new());
         for &(start, end) in part {
            op::decode_into(
               self.image,
               self.isa,
               start,
               end,
               usize::MAX,
               false,
               &mut steps,
            );
            calls.extend(steps.iter().filter_map(|step| {
               let Op::Call(target) = step.op else {
                  return None;
               };
               let site = u32::try_from(step.at.checked_sub(base)?).ok()?;
               let target = u32::try_from(target.checked_sub(base)?).ok()?;
               Some(u64::from(target) << 32 | u64::from(site))
            }));
         }
         calls.sort_unstable();
         calls
      });
      sorted::join(found)
   }

   /// Whether `addr` opens with a Thumb `push` that saves `lr`. ld merges
   /// adjacent `.ARM.exidx` entries with the same unwind data, so one listed
   /// span can hold several functions, and a call into it lands on one of
   /// these.
   fn thumb_prologue(&self, addr: usize) -> bool {
      if self.isa != Isa::Thumb2 {
         return false;
      }
      let Some(&[lo, hi, lo2, hi2]) = self.image.read(addr, 4) else {
         return false;
      };
      let (first, second) = (u16::from_le_bytes([lo, hi]), u16::from_le_bytes([lo2, hi2]));
      first & 0xFF00 == 0xB500 || (first == 0xE92D && second & 0x4000 != 0)
   }

   /// Ends each listed function at the starts in `splits` inside it.
   fn split_at(&mut self, splits: &[usize]) {
      if splits.is_empty() {
         return;
      }
      let mut split = Vec::with_capacity(self.functions.len() + splits.len());
      let mut next = splits.iter().copied().peekable();
      for &(start, end) in &self.functions {
         let mut from = start;
         while let Some(at) = next.next_if(|&at| at < end) {
            if at > from {
               split.push((from, at));
               from = at;
            }
         }
         split.push((from, end));
      }
      self.functions = split;
   }

   /// The function holding `addr`.
   #[must_use]
   pub fn function(&self, addr: usize) -> Option<Func<'_>> {
      let index = self
         .functions
         .partition_point(|&(start, _)| start <= addr)
         .checked_sub(1)?;
      let (start, end) = self.functions[index];
      (addr < end).then_some(Func {
         ix: self,
         start,
         end,
      })
   }

   /// Whether `addr` starts a statically linked `memcpy` or `memmove`, which
   /// PE arm64 builds call directly where ELF and Mach-O go through an import.
   /// Its first block compares `x0 - x1` with the length to catch overlap.
   #[must_use]
   pub fn is_block_copy(&self, addr: usize) -> bool {
      self.func(addr).is_ok_and(|func| {
         func.steps().iter().take(8).any(|step| {
            matches!(
               step.native,
               op::Native::Arm64(Insn::Other(word)) if word & 0xFFFF_FFE0 == 0xCB01_0000
            )
         })
      })
   }

   /// The function starting at `start`.
   pub fn func(&self, start: usize) -> Found<Func<'_>> {
      self
         .function(start)
         .filter(|func| func.start == start)
         .ok_or_else(|| format!("{start:#x} starts no function"))
   }

   /// The functions holding `sites`, each once.
   pub fn funcs(&self, sites: impl IntoIterator<Item = usize>) -> Funcs<'_> {
      let mut list = sites
         .into_iter()
         .filter_map(|site| self.function(site))
         .collect::<Vec<Func<'_>>>();
      list.sort_unstable_by_key(|func| func.start);
      list.dedup_by_key(|func| func.start);
      Funcs { list }
   }

   /// The gateway registry, walked once (it scans the whole image).
   pub fn registry(&self) -> Found<&GatewayRegistry> {
      self
         .registry
         .get_or_init(|| GatewayRegistry::locate(self.image).map_err(|err| err.to_string()))
         .as_ref()
         .map_err(Clone::clone)
   }

   fn tables(&self) -> &Tables {
      self
         .tables
         .get_or_init(|| self.build_tables(&self.functions))
   }

   fn build_tables(&self, functions: &[(usize, usize)]) -> Tables {
      let pack = |site: usize, target: usize| -> Option<u64> {
         let site = u32::try_from(site.checked_sub(self.base)?).ok()?;
         let target = u32::try_from(target.checked_sub(self.base)?).ok()?;
         Some(u64::from(target) << 32 | u64::from(site))
      };
      let (calls, addrs): (Vec<_>, Vec<_>) = across(functions, |part| {
         let (mut calls, mut addrs) = (Vec::new(), Vec::new());
         let mut steps = Vec::new();
         for &(start, end) in part {
            op::decode_into(self.image, self.isa, start, end, usize::MAX, false, &mut steps);
            for &step in &steps {
               match step.op {
                  Op::Call(target) => calls.extend(pack(step.at, target)),
                  Op::Jump(target) if !(start..end).contains(&target) => {
                     calls.extend(pack(step.at, target));
                  },
                  Op::Addr { target, .. } | Op::Global { target, .. } => {
                     addrs.extend(pack(step.at, target));
                  },
                  _ => {},
               }
            }
         }
         calls.sort_unstable();
         addrs.sort_unstable();
         (calls, addrs)
      })
      .into_iter()
      .unzip();
      Tables {
         calls: Refs(Cow::Owned(sorted::join(calls))),
         addrs: Refs(Cow::Owned(sorted::join(addrs))),
      }
   }

   /// Builds the reference tables now, which every query below needs.
   pub fn warm(&self) {
      self.tables();
      self.strs();
   }

   /// Lends the index's tables as [`Parts`], for a native plugin library
   /// with its own copy of this crate, which [`Index::from_parts`] reads.
   #[must_use]
   pub fn share(&self) -> Shared<'_> {
      self.warm();
      let spans = self
         .functions
         .iter()
         .map(|&span| <[usize; 2]>::from(span))
         .collect::<Vec<_>>();
      let tables = self.tables();
      let strs = self.strs();
      let parts = Parts {
         version:       PARTS_VERSION,
         base:          self.base,
         functions:     spans.as_ptr(),
         functions_len: spans.len(),
         calls:         tables.calls.0.as_ptr(),
         calls_len:     tables.calls.0.len(),
         addrs:         tables.addrs.0.as_ptr(),
         addrs_len:     tables.addrs.0.len(),
         strs:          strs.as_ptr(),
         strs_len:      strs.len(),
      };
      Shared {
         _spans: spans,
         parts,
         _index: PhantomData,
      }
   }

   /// An index of `image` over tables another copy of this crate built and
   /// lent through [`Index::share`]. Errs when they come from an incompatible
   /// version or another image.
   ///
   /// # Safety
   ///
   /// `parts` came from [`Index::share`] on an index of `image`, in this
   /// process, and the [`Shared`] holding them is never dropped.
   pub unsafe fn from_parts(
      image: &'img Image<'img>,
      isa: Isa,
      parts: &'static Parts,
   ) -> Found<Self> {
      /// # Safety
      ///
      /// `ptr` holds `len` `T`s for good, or `len` is 0.
      const unsafe fn slice<T>(ptr: *const T, len: usize) -> &'static [T] {
         if len == 0 || ptr.is_null() {
            return &[];
         }
         // SAFETY: the caller's.
         unsafe { std::slice::from_raw_parts(ptr, len) }
      }
      if parts.version != PARTS_VERSION {
         return Err(format!(
            "the index is version {}, this copy reads {PARTS_VERSION}",
            parts.version
         ));
      }
      let base = image
         .segments
         .iter()
         .map(|segment| segment.addr)
         .min()
         .unwrap_or(0);
      if parts.base != base {
         return Err(format!(
            "the index covers {:#x}, not this image at {base:#x}",
            parts.base
         ));
      }
      // SAFETY: `share` laid these arrays out with these lengths, and they
      // are never freed.
      let (functions, calls, addrs, strs) = unsafe {
         (
            slice(parts.functions, parts.functions_len),
            slice(parts.calls, parts.calls_len),
            slice(parts.addrs, parts.addrs_len),
            slice(parts.strs, parts.strs_len),
         )
      };
      let index = Self {
         image,
         isa,
         functions: functions
            .iter()
            .map(|&span| <(usize, usize)>::from(span))
            .collect(),
         base,
         tables: OnceLock::new(),
         strs: OnceLock::new(),
         registry: OnceLock::new(),
      };
      drop(index.tables.set(Tables {
         calls: Refs(Cow::Borrowed(calls)),
         addrs: Refs(Cow::Borrowed(addrs)),
      }));
      drop(index.strs.set(Cow::Borrowed(strs)));
      Ok(index)
   }

   /// `(site, target)` for every reference in `refs` landing in `targets`.
   fn range(&self, refs: &Refs, targets: Range<usize>) -> impl Iterator<Item = (usize, usize)> {
      let rva = |addr: usize| {
         u64::try_from(addr.saturating_sub(self.base))
            .unwrap_or(u64::MAX)
            .min(u64::from(u32::MAX) + 1)
      };
      let (low, high) = (rva(targets.start), rva(targets.end));
      let start = refs.0.partition_point(|&r| r >> 32 < low);
      let end = refs.0.partition_point(|&r| r >> 32 < high);
      refs.0[start..end].iter().map(|&r| {
         (
            self.base + (r & 0xFFFF_FFFF) as usize,
            self.base + (r >> 32) as usize,
         )
      })
   }

   /// The functions that load an address in `targets`.
   #[must_use]
   pub fn loaders(&self, targets: Range<usize>) -> Funcs<'_> {
      self.funcs(
         self
            .range(&self.tables().addrs, targets)
            .map(|(site, _)| site),
      )
   }

   /// [`Index::loaders`] with each arm64 outlined stub replaced by its
   /// callers, as ELF builds outline a load with the call it feeds.
   #[must_use]
   pub fn flat_loaders(&self, targets: Range<usize>) -> Funcs<'_> {
      let sites = self.loaders(targets).into_iter().flat_map(|func| {
         if self.outlined(func.start, 12).is_some() {
            self.call_sites(func.start)
         } else {
            vec![func.start]
         }
      });
      self.funcs(sites.collect::<Vec<_>>())
   }

   /// The sites that load an address in `targets`, with the address.
   pub fn loads_of(&self, targets: Range<usize>) -> Vec<(usize, usize)> {
      self.range(&self.tables().addrs, targets).collect()
   }

   pub fn all_loads(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
      self.range(&self.tables().addrs, 0..usize::MAX)
   }

   /// Every call and every tail jump out of a function, `(site, target)`,
   /// sorted by target.
   pub fn all_calls(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
      self.range(&self.tables().calls, 0..usize::MAX)
   }

   /// The call sites of `callee`.
   pub fn call_sites(&self, callee: usize) -> Vec<usize> {
      self
         .range(&self.tables().calls, callee..callee + 1)
         .map(|(site, _)| site)
         .collect()
   }

   /// The functions whose first `steps` instructions pass `keep`, checked on
   /// all cores.
   #[must_use]
   pub fn heads(&self, steps: usize, keep: impl Fn(&[Step]) -> bool + Sync) -> Funcs<'_> {
      let bytes = steps
         * match self.isa {
            Isa::Aarch64 | Isa::Thumb2 => 4,
            #[cfg(desktop_locators)]
            Isa::X86_64 { .. } => 15,
         };
      let starts = across(&self.functions, |part| {
         let mut head = Vec::new();
         part
            .iter()
            .filter(|&&(start, end)| {
               op::decode_into(
                  self.image,
                  self.isa,
                  start,
                  end.min(start + bytes),
                  steps,
                  true,
                  &mut head,
               );
               keep(&head)
            })
            .map(|&(start, _)| start)
            .collect::<Vec<_>>()
      })
      .into_iter()
      .flatten()
      .collect::<Vec<usize>>();
      self.funcs(starts)
   }

   /// Where the string or constant `needle` sits, per [`Image::find_data`].
   #[must_use]
   pub fn text(&self, needle: &[u8]) -> Vec<usize> {
      self.image.find_data(needle)
   }

   /// The functions that load the string literal holding `needle`. Each hit
   /// counts the loads of the closest literal start at or before it.
   #[must_use]
   pub fn literal(&self, needle: &[u8]) -> Funcs<'_> {
      let mut sites = Vec::new();
      for hit in self.text(needle) {
         let loads = self.loads_of(hit.saturating_sub(LITERAL_REACH)..hit + 1);
         let Some(closest) = loads.iter().map(|&(_, target)| target).max() else {
            continue;
         };
         sites.extend(
            loads
               .iter()
               .filter(|&&(_, target)| target == closest)
               .map(|&(site, _)| site),
         );
      }
      self.funcs(sites)
   }

   /// Every `(ptr, len)` pair in data that points at UTF-8 bytes in the image,
   /// sorted by `ptr`.
   pub fn strs(&self) -> &[StrSlot] {
      self.strs.get_or_init(|| {
         let width = self.image.pointer_width;
         // A 64-bit image read on a 32-bit host has no pointers it could use.
         let word = |bytes: &[u8]| -> usize {
            let mut raw = [0u8; 8];
            raw[..width].copy_from_slice(&bytes[..width]);
            usize::try_from(u64::from_le_bytes(raw)).unwrap_or(usize::MAX)
         };
         let mut found = Vec::new();
         for segment in self
            .image
            .segments
            .iter()
            .filter(|segment| !segment.executable)
         {
            let words = segment.bytes.len() / width;
            for index in 0..words.saturating_sub(1) {
               let at = index * width;
               let len = word(&segment.bytes[at + width..]);
               if !(1..=MAX_STR).contains(&len) {
                  continue;
               }
               let ptr = word(&segment.bytes[at..]);
               if let Some(bytes) = self.image.read(ptr, len)
                  && std::str::from_utf8(bytes).is_ok()
               {
                  found.push(StrSlot {
                     slot: segment.addr + at,
                     ptr,
                     len,
                  });
               }
            }
         }
         found.sort_unstable_by_key(|slot| (slot.ptr, slot.slot));
         Cow::Owned(found)
      })
   }

   /// The stored `&str`s whose bytes hold `addr`.
   pub fn strs_over(&self, addr: usize) -> impl Iterator<Item = StrSlot> + '_ {
      let strs = self.strs();
      let end = strs.partition_point(|slot| slot.ptr <= addr);
      let start = strs.partition_point(|slot| slot.ptr + MAX_STR <= addr);
      strs[start..end]
         .iter()
         .copied()
         .filter(move |slot| addr < slot.ptr + slot.len)
   }

   /// The bytes of a stored `&str`.
   #[must_use]
   pub fn str_of(&self, slot: StrSlot) -> &str {
      self
         .image
         .read(slot.ptr, slot.len)
         .and_then(|bytes| std::str::from_utf8(bytes).ok())
         .unwrap_or_default()
   }

   /// Every panic [`Location`] in the image.
   pub fn locations(&self) -> impl Iterator<Item = Location> + '_ {
      let width = self.image.pointer_width;
      self.strs().iter().filter_map(move |&file| {
         let bytes = self.image.read(file.ptr, file.len)?;
         if !bytes.ends_with(b".rs") {
            return None;
         }
         let line = self.image.read_u32(file.slot + 2 * width)?;
         let column = self.image.read_u32(file.slot + 2 * width + 4)?;
         ((1..1_000_000).contains(&line) && (1..1_000).contains(&column)).then_some(Location {
            file,
            line,
            column,
         })
      })
   }

   /// The [`Location`] stored at `addr`, if one is.
   #[must_use]
   pub fn location_at(&self, addr: usize) -> Option<Location> {
      let width = self.image.pointer_width;
      let file = StrSlot {
         slot: addr,
         ptr:  self.image.read_usize(addr)?,
         len:  self.image.read_usize(addr + width)?,
      };
      if file.len > MAX_STR || !self.image.read(file.ptr, file.len)?.ends_with(b".rs") {
         return None;
      }
      let line = self.image.read_u32(addr + 2 * width)?;
      let column = self.image.read_u32(addr + 2 * width + 4)?;
      ((1..1_000_000).contains(&line) && (1..1_000).contains(&column)).then_some(Location {
         file,
         line,
         column,
      })
   }

   /// The functions that can panic at a [`Location`] in a file whose path
   /// ends in `suffix`, `/` matching either separator.
   #[must_use]
   pub fn source(&self, suffix: &str) -> Funcs<'_> {
      let sites = self
         .locations()
         .filter(|location| location.ends_with(self, suffix))
         .flat_map(|location| {
            self
               .loads_of(location.file.slot..location.file.slot + 1)
               .into_iter()
               .map(|(site, _)| site)
         })
         .collect::<Vec<usize>>();
      self.funcs(sites)
   }

   /// The functions that enter a tracing span or event whose target is
   /// `target`, like `libdiscord_media::fetch`, through the callsite its
   /// metadata names.
   #[must_use]
   pub fn tracing(&self, target: &str) -> Funcs<'_> {
      let width = self.image.pointer_width;
      let mut sites = Vec::new();
      for hit in self.text(target.as_bytes()) {
         for slot in self.strs_over(hit) {
            if slot.ptr != hit || slot.len != target.len() {
               continue;
            }
            // The metadata's field set names its callsite static, and the
            // callsite points back at the metadata, which opens a few words
            // before `name: &str`. Code loads the callsite.
            let name = slot.slot.saturating_sub(2 * width);
            let opens = name.saturating_sub(6 * width)..name + 1;
            let back = |callsite: usize| {
               (0..6).any(|word| {
                  self
                     .image
                     .read_usize(callsite + word * width)
                     .is_some_and(|meta| opens.contains(&meta))
               })
            };
            for word in (name..name + 14 * width).step_by(width) {
               let Some(callsite) = self.image.read_usize(word).filter(|&at| back(at)) else {
                  continue;
               };
               sites.extend(
                  self
                     .loads_of(callsite..callsite + 1)
                     .into_iter()
                     .map(|(site, _)| site),
               );
            }
         }
      }
      self.funcs(sites)
   }
}

/// `work` over `functions` split across the cores, in order. Targets with one
/// thread, wasm among them, run it inline.
#[expect(
   clippy::needless_collect,
   reason = "every chunk spawns before the first join"
)]
fn across<T: Send>(
   functions: &[(usize, usize)],
   work: impl Fn(&[(usize, usize)]) -> T + Sync,
) -> Vec<T> {
   let threads = std::thread::available_parallelism().map_or(1, usize::from);
   if threads <= 1 {
      return vec![work(functions)];
   }
   let chunk = functions.len().div_ceil(threads).max(1);
   let work = &work;
   std::thread::scope(|scope| {
      let handles = functions
         .chunks(chunk)
         .map(|part| scope.spawn(move || work(part)))
         .collect::<Vec<_>>();
      handles
         .into_iter()
         .map(|handle| {
            handle
               .join()
               .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
         })
         .collect()
   })
}

/// A `core::panic::Location`, `{ file: &str, line: u32, col: u32 }`.
#[derive(Clone, Copy, Debug)]
pub struct Location {
   pub file:   StrSlot,
   pub line:   u32,
   pub column: u32,
}

impl Location {
   fn ends_with(&self, ix: &Index<'_>, suffix: &str) -> bool {
      let file = ix.str_of(self.file).as_bytes();
      file.len() >= suffix.len()
         && file[file.len() - suffix.len()..]
            .iter()
            .zip(suffix.as_bytes())
            .all(|(&have, &want)| have == want || (want == b'/' && have == b'\\'))
   }
}

/// A function the unwind table bounds.
#[derive(Clone, Copy)]
pub struct Func<'ix> {
   ix:        &'ix Index<'ix>,
   pub start: usize,
   pub end:   usize,
}

impl std::fmt::Debug for Func<'_> {
   fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      write!(f, "{:#x}", self.start)
   }
}

impl<'ix> Func<'ix> {
   #[must_use]
   pub const fn size(&self) -> usize {
      self.end - self.start
   }

   #[must_use]
   pub fn steps(&self) -> Vec<Step> {
      op::decode(self.ix.image, self.ix.isa, self.start, self.end)
   }

   /// The first `count` steps, decoding no further.
   #[must_use]
   pub fn head(&self, count: usize) -> Vec<Step> {
      op::decode_head(self.ix.image, self.ix.isa, self.start, self.end, count)
   }

   /// The functions this one calls, in instruction order, tail jumps
   /// included. On arm64 the outliner turns repeated sequences into a few
   /// frameless instructions ending in `b T` or `ret`: a call to one counts as
   /// a call to `T`, or as none.
   #[must_use]
   pub fn calls(&self) -> Vec<usize> {
      self
         .calls_at()
         .into_iter()
         .map(|(_, callee)| callee)
         .collect()
   }

   /// [`Func::calls`] with the address of each call site.
   #[must_use]
   pub fn calls_at(&self) -> Vec<(usize, usize)> {
      self
         .steps()
         .iter()
         .filter_map(|step| self.callee(step).map(|target| (step.at, target)))
         .collect()
   }

   #[must_use]
   pub fn callee(&self, step: &Step) -> Option<usize> {
      match step.op {
         Op::Call(target) => self.through_outlined(target),
         Op::Jump(target) if !(self.start..self.end).contains(&target) => Some(target),
         _ => None,
      }
   }

   pub(crate) fn through_outlined(&self, target: usize) -> Option<usize> {
      self.ix.outlined(target, 6).map_or(Some(target), |stub| {
         match stub.last().map(|step| step.op) {
            Some(Op::Jump(tail)) => Some(tail),
            _ => None,
         }
      })
   }

   /// [`Func::steps`] with each arm64 outlined stub's instructions in place of
   /// the call or tail jump to it. A stub a call reaches that ends in `b T`
   /// becomes a call to `T`, one ending in `br xN` a call through `xN`, and one
   /// ending in `ret` returns to the caller.
   /// macOS setters open with a 7-instruction stub saving their arguments.
   #[must_use]
   pub fn flat_steps(&self) -> Vec<Step> {
      self.flatten(false)
   }

   /// [`Func::flat_steps`] with each call to an [`Index::x86_leaf`] replaced
   /// by the leaf's body, for locators reading stores the leaf makes.
   #[must_use]
   pub fn leaf_steps(&self) -> Vec<Step> {
      self.flatten(true)
   }

   fn flatten(&self, leaves: bool) -> Vec<Step> {
      const MOST: usize = 12;
      let mut flat = Vec::new();
      for step in self.steps() {
         let (target, called) = match step.op {
            Op::Call(target) => (target, true),
            Op::Jump(target) if !(self.start..self.end).contains(&target) => (target, false),
            _ => {
               flat.push(step);
               continue;
            },
         };
         let Some(mut stub) = self
            .ix
            .outlined(target, MOST)
            .or_else(|| (leaves && called).then(|| self.ix.x86_leaf(target)).flatten())
         else {
            flat.push(step);
            continue;
         };
         if let Some(last) = stub.last_mut() {
            match last.op {
               Op::Jump(tail) if called => last.op = Op::Call(tail),
               Op::Ret if called => {
                  stub.pop();
               },
               _ if called && let Native::Arm64(Insn::Br { rn }) = last.native => {
                  last.native = Native::Arm64(Insn::Blr { rn });
               },
               _ => {},
            }
         }
         flat.extend(stub);
      }
      flat
   }

   /// The addresses this function loads, in instruction order.
   #[must_use]
   pub fn loads(&self) -> Vec<usize> {
      self
         .steps()
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Addr { target, .. } | Op::Global { target, .. } => Some(target),
               _ => None,
            }
         })
         .collect()
   }

   #[must_use]
   pub fn callers(&self) -> Funcs<'ix> {
      self.ix.funcs(self.ix.call_sites(self.start))
   }

   /// [`Func::callers`] with each arm64 outlined stub that ends in a jump
   /// here replaced by the stub's own callers.
   #[must_use]
   pub fn flat_callers(&self) -> Funcs<'ix> {
      self.ix.funcs(self.flat_call_sites())
   }

   /// The sites calling this function, each arm64 outlined stub that ends in
   /// a jump here standing for the stub's own call sites.
   #[must_use]
   pub fn flat_call_sites(&self) -> Vec<usize> {
      self
         .ix
         .call_sites(self.start)
         .into_iter()
         .flat_map(|site| {
            let stub = self.ix.function(site).filter(|caller| {
               self.ix.outlined(caller.start, 12).is_some_and(|steps| {
                  steps.last().map(|step| step.op) == Some(Op::Jump(self.start))
               })
            });
            stub.map_or_else(|| vec![site], |stub| self.ix.call_sites(stub.start))
         })
         .collect()
   }

   /// The function after this one in the image.
   #[must_use]
   pub fn next(&self) -> Option<Self> {
      let at = self
         .ix
         .functions
         .partition_point(|&(start, _)| start < self.end);
      let &(start, end) = self.ix.functions.get(at)?;
      Some(Self {
         ix: self.ix,
         start,
         end,
      })
   }

   /// The `n`th function this one calls.
   pub fn call(&self, n: usize) -> Found<Self> {
      let callee = *self
         .calls()
         .get(n)
         .ok_or_else(|| format!("{self:?} makes no call {n}"))?;
      self.ix.func(callee)
   }
}

/// A set of functions, sorted by start, each once.
pub struct Funcs<'ix> {
   list: Vec<Func<'ix>>,
}

impl<'ix> Funcs<'ix> {
   #[must_use]
   pub fn filter(self, keep: impl Fn(&Func<'ix>) -> bool) -> Self {
      Self {
         list: self.list.into_iter().filter(|func| keep(func)).collect(),
      }
   }

   /// The only function, or how many there were.
   pub fn one(&self, what: &str) -> Found<Func<'ix>> {
      one(what, &self.list)
   }

   /// Every function that calls one of these.
   #[must_use]
   pub fn callers(&self) -> Self {
      let Some(first) = self.list.first() else {
         return Self { list: Vec::new() };
      };
      first.ix.funcs(
         self
            .list
            .iter()
            .flat_map(|func| first.ix.call_sites(func.start)),
      )
   }

   /// These functions that also appear in `other`.
   #[must_use]
   pub fn and(self, other: &Self) -> Self {
      self.filter(|func| other.list.iter().any(|them| them.start == func.start))
   }

   #[must_use]
   pub const fn len(&self) -> usize {
      self.list.len()
   }

   #[must_use]
   pub const fn is_empty(&self) -> bool {
      self.list.is_empty()
   }

   pub fn iter(&self) -> impl Iterator<Item = &Func<'ix>> {
      self.list.iter()
   }
}

impl<'ix> IntoIterator for Funcs<'ix> {
   type IntoIter = std::vec::IntoIter<Func<'ix>>;
   type Item = Func<'ix>;

   fn into_iter(self) -> Self::IntoIter {
      self.list.into_iter()
   }
}

/// Whether `steps` address memory through a callee-saved register before
/// writing it, which only code running in its caller's frame does. Longer
/// Mach-O stubs move whole values this way.
fn borrows_frame(steps: &[Step]) -> bool {
   const CALLEE_SAVED: u32 = 0x1FF8_0000;
   let mut written = 0_u32;
   steps.iter().any(|step| {
      let base = match step.op {
         Op::Load { base, .. }
         | Op::Store { base, .. }
         | Op::LoadPair { base, .. }
         | Op::StorePair { base, .. }
         | Op::Offset { base, .. } => Some(base),
         _ => None,
      };
      let borrowed = base.is_some_and(|base| CALLEE_SAVED & !written & 1 << base != 0);
      written |= step.writes;
      borrowed
   })
}

#[cfg(test)]
pub(crate) mod test_image {
   use std::borrow::Cow;

   use phoenix_hook::image::{
      Format,
      FunctionStarts,
      Image,
      Segment,
   };

   use super::{
      Index,
      Isa,
   };

   pub const BASE: usize = 0x1000;

   /// An image of one code segment holding `bytes` at [`BASE`].
   pub fn image(format: Format, bytes: Vec<u8>) -> Image<'static> {
      Image {
         path: "test".to_owned(),
         format,
         build_id: None,
         segments: vec![Segment {
            addr:       BASE,
            bytes:      Cow::Owned(bytes),
            executable: true,
            writable:   false,
         }],
         eh_frame_hdr: None,
         arm_exidx: None,
         pdata: None,
         guard_dispatch: None,
         pointer_width: 8,
         function_starts: None,
         data_hits: phoenix_hook::image::DataHits::default(),
      }
   }

   /// `read` over one arm64 function of `words` with the index it is in.
   pub fn arm64<T>(words: &[u32], read: impl Fn(&Index<'_>) -> T) -> T {
      let mut code = words
         .iter()
         .flat_map(|word| word.to_le_bytes())
         .collect::<Vec<_>>();
      // The list of function starts: one, a byte past `BASE - 1`.
      code.push(1);
      let mut image = image(Format::MachO, code);
      image.function_starts = Some(FunctionStarts::new(BASE + 4 * words.len(), 1, BASE - 1));
      read(&Index::new(&image, Isa::Aarch64))
   }
}

#[cfg(test)]
mod share_tests {
   use std::borrow::Cow;

   use phoenix_hook::image::{
      Format,
      Image,
      Segment,
   };

   use super::*;

   /// A code segment and a data segment holding one `&str` to "hello".
   fn image() -> Image<'static> {
      const TEXT: usize = test_image::BASE + 0x100;
      let mut data = Vec::new();
      data.extend_from_slice(&TEXT.to_le_bytes());
      data.extend_from_slice(&5usize.to_le_bytes());
      let mut text = vec![0xC3u8; 0x100];
      text.extend_from_slice(b"hello");
      let mut image = test_image::image(Format::Elf, text);
      image.pointer_width = size_of::<usize>();
      image.segments.push(Segment {
         addr:       0x4000,
         bytes:      Cow::Owned(data),
         executable: false,
         writable:   false,
      });
      image
   }

   #[test]
   fn an_index_rebuilt_from_its_parts_holds_the_same_tables() {
      let image = Box::leak(Box::new(image()));
      let index = Box::leak(Box::new(Index::new(image, Isa::HOST)));
      let shared = Box::leak(Box::new(index.share()));
      // SAFETY: the parts come from an index of `image` and are never freed.
      let copy = unsafe { Index::from_parts(image, Isa::HOST, shared.parts()) }.unwrap();
      assert_eq!(copy.strs().len(), 1);
      assert_eq!(copy.strs()[0].ptr, index.strs()[0].ptr);
      assert_eq!(copy.functions, index.functions);
      assert_eq!(copy.base, index.base);
   }
}
