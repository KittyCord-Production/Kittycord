//! Desktop Phoenix's `libdiscord/crates/http` transport.
//!
//! Every REST request passes the one-method `dyn Transport`
//! (`ReqwestTransport::send(&self, req) -> Pin<Box<dyn Future>>`), so hooking
//! `send` and the boxed `SendFuture`'s `poll` sees each request and response.

use std::collections::{
   HashMap,
   HashSet,
};

use phoenix_hook::{
   arm64::{
      Insn,
      thunk_target,
   },
   image::{
      Format,
      Image,
   },
};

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
         self,
         Regs,
         Val,
      },
      op,
   },
   locate::{
      ARG,
      arg_offset,
      copies,
      regs_of,
      seeded_steps,
   },
};

/// Unique error string inside `ReqwestTransport::send` when handed a mobile
/// host-file body.
const HOST_FILE_ANCHOR: &[u8] = b"a host file body needs the host's transport";

/// The size of `http::HeaderMap`, which `send`'s request starts with.
pub const HEADER_MAP_SIZE: usize = 0x60;
/// The size of the request's body enum.
pub const BODY_SIZE: usize = 0x38;
/// The size of a `String`, and of an `http::Method`.
pub const STRING_SIZE: usize = 0x18;
/// The size of `poll`'s result while it carries the body in a `Vec`.
pub const BUFFERED_RESULT_SIZE: usize = 0x80;
/// The size of `poll`'s result once it carries the body as a stream, on
/// build 2233.
pub const STREAMED_RESULT_SIZE: usize = 0x1C8;
/// Where a streamed result keeps its body's kind, then the boxed
/// `dyn Stream`.
pub const STREAMED_BODY: usize = 0x178;
/// Where a streamed result keeps the response's `http::HeaderMap`.
pub const STREAMED_HEADERS: usize = STREAMED_BODY - HEADER_MAP_SIZE;

/// Where `send`'s request keeps the fields the runtime reads, after the
/// `http::HeaderMap` it starts with. Builds move them as fields are added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestLayout {
   /// The body enum's tag, followed by its `Bytes`.
   pub body:      usize,
   /// The tag of an empty body, with a `Bytes` body's one past it. 0 until
   /// 2.0.100825, whose body keeps a variant's own field in the tag's place
   /// and numbers the others from 2.
   pub empty_tag: u64,
   /// The URL `String`.
   pub url:       usize,
   /// The `http::Method`.
   pub method:    usize,
   /// The request's size: the end of the furthest field `send` reads,
   /// rounded up to its 8-byte alignment.
   pub size:      usize,
}

impl RequestLayout {
   /// The tag of a body holding `Bytes`.
   #[must_use]
   pub const fn bytes_tag(self) -> u64 {
      self.empty_tag + 1
   }
}

/// What Discord's API client sets on a request between the fields [`RequestLayout`] locates, as
/// 2.0.100825 lays it out, so a request built from scratch copies them from one of Discord's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestExtras {
   /// `Option` of the redirect policy, 24 bytes: a `u32` tag (`u32::MAX` none, 2 an
   /// `Arc<dyn Fn>` at +8 with its vtable at +16).
   pub redirect: usize,
   /// Three `Option<Duration>`s, 16 bytes each.
   pub timeouts: usize,
   /// The client's number, the request's sequence number and a count, 24 bytes.
   pub ids:      usize,
   /// `Option<Arc<str>>`: the route template, like `/channels/:id/messages`.
   pub route:    usize,
   /// `Option<Arc<str>>`: a traffic label Discord leaves off API requests.
   pub label:    usize,
   /// Flag bytes up to the request's end, after 24 bytes Discord leaves zero.
   pub flags:    usize,
}

impl RequestExtras {
   /// The extras around `layout`'s fields, when its gaps have 2.0.100825's sizes.
   pub fn of(layout: RequestLayout) -> Found<Self> {
      let ids = layout.method + STRING_SIZE;
      let extras = Self {
         redirect: HEADER_MAP_SIZE,
         timeouts: layout.url + STRING_SIZE,
         ids,
         route: ids + 0x18,
         label: ids + 0x28,
         flags: ids + 0x50,
      };
      let fits = layout.body == extras.redirect + 0x18
         && layout.url == layout.body + BODY_SIZE
         && layout.method == extras.timeouts + 0x30
         && layout.size == extras.flags + 8;
      fits
         .then_some(extras)
         .ok_or_else(|| format!("request {layout:x?} is not laid out as 2.0.100825's"))
   }
}

/// How `poll` hands back a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResponseLayout {
   /// The whole body in a `Vec`, in a [`BUFFERED_RESULT_SIZE`] result.
   Buffered,
   /// The body as a stream at [`STREAMED_BODY`], read after `poll` returns.
   Streamed {
      /// The `u16` status.
      status: usize,
   },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HttpTransport {
   /// Every `dyn Transport` vtable slot holding `send`, one per codegen unit
   /// that built one.
   pub send_slots:   Vec<usize>,
   pub send_fn:      usize,
   pub request:      RequestLayout,
   /// Every `SendFuture` vtable slot holding `poll`.
   pub poll_slots:   Vec<usize>,
   pub poll_fn:      usize,
   pub response:     Found<ResponseLayout>,
   /// The host's `__rust_alloc(size, align)`, located on x86 only.
   pub host_alloc:   Option<usize>,
   /// The host's `__rust_dealloc(ptr, size, align)`, located on x86 only.
   pub host_dealloc: Option<usize>,
}

/// `send` by the anchor string it loads, its `dyn Transport` slots by value,
/// and the `SendFuture` vtable by the address `send` or a small callee boxing
/// the future loads.
pub fn http_transport(ix: &Index<'_>) -> Found<HttpTransport> {
   let image = ix.image;
   if image.pointer_width != 8 {
      return Err("not a 64-bit image".to_owned());
   }
   // Newer builds inline the anchor's error into other host-file
   // callers too, so `send` is the loader a `dyn Transport` vtable holds.
   let mut sends = Vec::new();
   for anchor in ix.text(HOST_FILE_ANCHOR) {
      sends.extend(
         ix.loaders(anchor..anchor + 1)
            .into_iter()
            .map(|func| (func, vtable_slots(image, func.start, 1..=0x2000)))
            .filter(|(_, slots)| !slots.is_empty()),
      );
   }
   sends.sort_by_key(|(func, _)| func.start);
   sends.dedup_by_key(|(func, _)| func.start);
   let (send, send_slots) = match <[_; 1]>::try_from(sends) {
      Ok([only]) => only,
      Err(found) => {
         return Err(format!(
            "{} functions in a Transport vtable load the transport anchor",
            found.len()
         ));
      },
   };
   let request = request_layout(ix, &send.flat_steps())?;
   let (vtable, poll_fn, boxer) = poll_vtable(ix, &send)?;
   let mut poll_slots = vtable_slots(image, poll_fn, 0x100..=0x4000);
   if !poll_slots.contains(&(vtable + 24)) {
      poll_slots.push(vtable + 24);
   }
   let response = ix
      .func(poll_fn)
      .and_then(|poll| response_layout(ix, poll.flat_steps()));
   let (host_alloc, host_dealloc) = match (ix.isa, boxer) {
      (Isa::X86_64 { .. }, Some(boxer)) => x86_allocator(ix, &send, boxer),
      _ => (None, None),
   };
   Ok(HttpTransport {
      send_slots,
      send_fn: send.start,
      request,
      poll_slots,
      poll_fn,
      response,
      host_alloc,
      host_dealloc,
   })
}

/// Every vtable slot holding `method` as its first method, at `vtable + 24`
/// after `[drop, size, align]`, with a size in `sizes`.
pub(crate) fn vtable_slots(
   image: &Image<'_>,
   method: usize,
   sizes: std::ops::RangeInclusive<usize>,
) -> Vec<usize> {
   let mut slots = image
      .pointers_to(method)
      .into_iter()
      .filter(|&slot| {
         let Some(vtable) = slot.checked_sub(24) else {
            return false;
         };
         let (Some(drop_fn), Some(size), Some(align)) = (
            image.read_usize(vtable),
            image.read_usize(vtable + 8),
            image.read_usize(vtable + 16),
         ) else {
            return false;
         };
         image.is_function(drop_fn)
            && sizes.contains(&size)
            && align.is_power_of_two()
            && align <= 64
      })
      .collect::<Vec<_>>();
   slots.sort_unstable();
   slots.dedup();
   slots
}

/// The `SendFuture` vtable a small callee of `send` that boxes the future
/// loads, or else `send` itself, as `(vtable, poll, boxer)`.
fn poll_vtable(ix: &Index<'_>, send: &Func<'_>) -> Found<(usize, usize, Option<usize>)> {
   let image = ix.image;
   let mut boxers = send
      .calls()
      .into_iter()
      .filter(|&callee| image.is_function(callee))
      .filter_map(|callee| ix.func(callee).ok())
      .filter(|func| func.size() <= 0x80)
      .collect::<Vec<_>>();
   boxers.dedup_by_key(|func| func.start);
   for group in [boxers, vec![*send]] {
      let mut found = group
         .iter()
         .flat_map(|func| {
            func.loads().into_iter().filter_map(|vtable| {
               let read = |at: usize| image.read_usize(vtable.checked_add(at)?);
               let (drop_fn, size, align, poll) = (read(0)?, read(8)?, read(16)?, read(24)?);
               (image.is_function(drop_fn)
                  && image.is_function(poll)
                  && (0x100..=0x4000).contains(&size)
                  && align == 8)
                  .then_some((vtable, poll, func.start))
            })
         })
         .collect::<Vec<_>>();
      found.sort_unstable();
      found.dedup_by_key(|&mut (vtable, ..)| vtable);
      match found[..] {
         [] => {},
         [(vtable, poll, boxer)] => {
            return Ok((vtable, poll, (boxer != send.start).then_some(boxer)));
         },
         _ => return Err(format!("{} SendFuture vtable candidates", found.len())),
      }
   }
   Err("SendFuture vtable not found".to_owned())
}

/// What a register or stack slot holds while `send` reads its request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
   /// A pointer to the request field at this offset.
   Field(usize),
   /// The value of the request field at this offset.
   Value(usize),
   /// The value of the request field at this offset, less this: a niche
   /// enum's tag turned into its variant's index.
   Less(usize, u64),
   /// The stack pointer at entry plus this.
   Frame(isize),
   Imm(u64),
}

impl Held {
   /// Larger displacements are globals or stack slots, not request fields.
   const FIELD_LIMIT: isize = 0x1000;
   /// The frame `sp` stands for once it moves by an amount the walk can't
   /// see, like Win64's `sub rsp, rax` after `__chkstk`. No slot relative to
   /// the entry's `sp` reaches it, and slots past it stay apart.
   const MOVED_FRAME: Self = Self::Frame(isize::MIN / 2);

   fn offset(self, by: isize) -> Option<Self> {
      match self {
         Self::Field(at) if (0..Self::FIELD_LIMIT).contains(&by) => {
            Some(Self::Field(at + by.cast_unsigned()))
         },
         Self::Frame(at) => Some(Self::Frame(at + by)),
         Self::Value(at) if (-Self::FIELD_LIMIT..0).contains(&by) => {
            u64::try_from(by.unsigned_abs())
               .ok()
               .map(|by| Self::Less(at, by))
         },
         _ => None,
      }
   }

   const fn loaded(self) -> Option<Self> {
      match self {
         Self::Field(at) => Some(Self::Value(at)),
         _ => None,
      }
   }
}

/// Registers, vector registers and frame slots as `send` reads its request.
struct RequestWalk {
   regs:  [Option<Held>; 32],
   vregs: [Option<usize>; 32],
   /// Frame slots a request field's value or pointer was stored to.
   frame: HashMap<isize, Held>,
   /// The end of the furthest request byte read or written.
   end:   usize,
}

impl RequestWalk {
   fn reg(&self, reg: Reg) -> Option<Held> {
      self.regs[usize::from(reg)]
   }

   /// The request field `reg` points at, directly or through a frame slot a
   /// copy of the field was stored to.
   fn stands_for(&self, reg: Reg) -> Option<usize> {
      match self.reg(reg)? {
         Held::Field(at) => Some(at),
         Held::Frame(slot) => {
            match self.frame.get(&slot)? {
               &Held::Value(at) => Some(at),
               _ => None,
            }
         },
         _ => None,
      }
   }

   fn call(&mut self, isa: Isa) {
      for (at, held) in self.regs.iter_mut().enumerate() {
         if isa.caller_saved() & 1 << at != 0 {
            *held = None;
         }
      }
      self.vregs = [None; 32];
   }

   /// Notes `len` bytes of the request touched at `at`.
   fn touch(&mut self, at: Option<Held>, len: usize) {
      if let Some(Held::Field(at)) = at {
         self.end = self.end.max(at + len);
      }
   }

   fn vector(&mut self, moved: VectorMove) {
      let at = self
         .reg(moved.base)
         .and_then(|held| held.offset(moved.offset));
      self.touch(at, moved.len);
      match (moved.load, moved.len, at) {
         (true, 16, Some(Held::Field(at))) => self.vregs[moved.vreg] = Some(at),
         (true, ..) => self.vregs[moved.vreg] = None,
         (false, len, Some(Held::Frame(slot))) => {
            match self.vregs[moved.vreg] {
               Some(at) if len == 16 => self.frame.insert(slot, Held::Value(at)),
               _ => self.frame.remove(&slot),
            };
         },
         (false, ..) => {},
      }
   }

   /// Whether `step` copies the request's headers out whole: a `rep movs` of
   /// [`HEADER_MAP_SIZE`] bytes, or a call `memcpy(_, req, HEADER_MAP_SIZE)`.
   fn copies_headers(&self, image: &Image<'_>, step: &Step, [req, len]: [Reg; 2]) -> bool {
      const RCX: Reg = 1;
      const RSI: Reg = 6;
      let copies = |from: Reg, count: Reg, width: usize| {
         self.reg(from) == Some(Held::Field(0))
            && self.reg(count) == Some(Held::Imm((HEADER_MAP_SIZE / width) as u64))
      };
      rep_width(image, step).is_some_and(|width| copies(RSI, RCX, width))
         || (flow::calls(step) && copies(req, len, 1))
   }

   /// The field and empty tag of a niche-decoded tag an arm64 compare in `step`
   /// tests.
   fn tests_niche(&self, step: &Step) -> Option<(usize, u64)> {
      match step.native {
         Native::Arm64(Insn::CmpImm { rn: tested, .. } | Insn::Cbz { rt: tested, .. }) => {
            match self.reg(tested)? {
               Held::Less(at, by) => Some((at, by)),
               _ => None,
            }
         },
         _ => None,
      }
   }

   /// Marks the 16-byte pieces of the request's start a vector load in `step`
   /// copies.
   fn copies_vector(&self, image: &Image<'_>, step: &Step, copied: &mut [bool]) {
      let Some(moved) = vector_move(image, step).filter(|moved| moved.load) else {
         return;
      };
      let Some(Held::Field(from)) = self.reg(moved.base).and_then(|held| held.offset(moved.offset))
      else {
         return;
      };
      if !from.is_multiple_of(16) {
         return;
      }
      for piece in (from..from + moved.len).step_by(16) {
         if let Some(slot) = copied.get_mut(piece / 16) {
            *slot = true;
         }
      }
   }

   fn step(&mut self, isa: Isa, step: &Step) {
      let before = self.regs;
      let sp = isa.sp();
      for (at, held) in self.regs.iter_mut().enumerate() {
         if step.writes & 1 << at != 0 {
            *held = None;
         }
      }
      let of = |reg: Reg| before[usize::from(reg)];
      let at = |base: Reg, offset: isize| of(base)?.offset(offset);
      match step.op {
         Op::Load {
            base, offset, size, ..
         }
         | Op::Store {
            base, offset, size, ..
         } => self.touch(at(base, offset), usize::from(size)),
         Op::LoadPair {
            base, offset, size, ..
         }
         | Op::StorePair {
            base, offset, size, ..
         } => self.touch(at(base, offset), 2 * usize::from(size)),
         _ => {},
      }
      match step.op {
         Op::Imm { reg, value } => self.set(reg, Some(Held::Imm(value))),
         Op::Move { dst, src } => self.set(dst, of(src)),
         Op::Offset { reg, base, offset } => self.set(reg, at(base, offset)),
         Op::Load {
            reg, base, offset, ..
         } => {
            let held = match at(base, offset) {
               Some(Held::Frame(slot)) => self.frame.get(&slot).copied(),
               held => held.and_then(Held::loaded),
            };
            self.set(reg, held);
         },
         Op::LoadPair {
            regs: [first, second],
            base,
            offset,
            size,
         } => {
            self.set(first, at(base, offset).and_then(Held::loaded));
            self.set(
               second,
               at(base, offset + isize::from(size)).and_then(Held::loaded),
            );
         },
         Op::Store {
            value,
            base,
            offset,
            size,
         } => {
            if let Some(Held::Frame(slot)) = at(base, offset) {
               match value {
                  Value::Reg(value) if size == 8 && value != isa.sp() => {
                     match of(value) {
                        Some(held @ (Held::Field(_) | Held::Value(_))) => {
                           self.frame.insert(slot, held)
                        },
                        _ => self.frame.remove(&slot),
                     };
                  },
                  _ => {
                     self.frame.remove(&slot);
                  },
               }
            }
         },
         _ => {},
      }
      if let Native::Arm64(Insn::Writeback {
         rt,
         rn,
         imm,
         load: true,
      }) = step.native
      {
         let next = at(rn, imm);
         self.set(rn, next);
         self.set(rt, next.and_then(Held::loaded));
      } else if let Some((reg, by)) = step.writeback {
         self.set(reg, at(reg, by));
      }
      if before[usize::from(sp)].is_some() && self.reg(sp).is_none() {
         self.set(sp, Some(Held::MOVED_FRAME));
      }
   }

   fn set(&mut self, reg: Reg, held: Option<Held>) {
      self.regs[usize::from(reg)] = held;
   }

   /// What a niche enum's tag turns into on its way to a jump table, which
   /// the plain steps leave unknown: x86 `sub r, imm` of a loaded tag, and a
   /// conditional move or `csel` picking between the result and the dataful
   /// variant's constant index.
   fn niche(&self, image: &Image<'_>, step: &Step) -> Option<(Reg, Held)> {
      let picks = |dst: Reg, first: Reg, second: Reg| {
         match (self.reg(first)?, self.reg(second)?) {
            (less @ Held::Less(..), Held::Imm(_)) | (Held::Imm(_), less @ Held::Less(..)) => {
               Some((dst, less))
            },
            _ => None,
         }
      };
      match step.native {
         Native::X86(mnemonic) => {
            use iced_x86::{
               Mnemonic,
               OpKind,
            };
            let select = matches!(
               mnemonic,
               Mnemonic::Cmova
                  | Mnemonic::Cmovae
                  | Mnemonic::Cmovb
                  | Mnemonic::Cmovbe
                  | Mnemonic::Cmove
                  | Mnemonic::Cmovne
                  | Mnemonic::Cmovg
                  | Mnemonic::Cmovge
                  | Mnemonic::Cmovl
                  | Mnemonic::Cmovle
            );
            if mnemonic != Mnemonic::Sub && !select {
               return None;
            }
            let insn = x86_insn(image, step)?;
            if insn.op0_kind() != OpKind::Register || !insn.op0_register().is_gpr64() {
               return None;
            }
            let dst = Reg::try_from(insn.op0_register().number()).ok()?;
            match insn.op1_kind() {
               OpKind::Register if select => {
                  let src = Reg::try_from(insn.op1_register().full_register().number()).ok()?;
                  picks(dst, dst, src)
               },
               OpKind::Immediate8to64 | OpKind::Immediate32to64 if !select => {
                  let Some(Held::Value(at)) = self.reg(dst) else {
                     return None;
                  };
                  let by = u64::try_from(insn.immediate(1).cast_signed()).ok()?;
                  Some((dst, Held::Less(at, by)))
               },
               _ => None,
            }
         },
         Native::Arm64(Insn::Other(word)) if word & 0x7FE0_0C00 == 0x1A80_0000 => {
            let reg = |at: u32| Reg::try_from((word >> at) & 31).ok();
            picks(reg(0)?, reg(5)?, reg(16)?)
         },
         _ => None,
      }
   }
}

/// A 16-byte vector register's load or store, `len` bytes from `base +
/// offset`: x86 `movups`-style moves, arm64 `ldr`/`str` of a `q` register, or
/// its `stp` of two.
#[derive(Clone, Copy)]
struct VectorMove {
   load:   bool,
   vreg:   usize,
   base:   Reg,
   offset: isize,
   len:    usize,
}

/// The vector register `step` moves through memory, or one it overwrites
/// otherwise, as a `VectorMove` of `len` 0.
#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "each field is masked to its encoded width before the cast"
)]
fn vector_move(image: &Image<'_>, step: &Step) -> Option<VectorMove> {
   match step.native {
      Native::X86(mnemonic) if matches!(step.op, Op::Other) => {
         use iced_x86::{
            Mnemonic,
            OpKind,
            Register,
         };
         let insn = x86_insn(image, step)?;
         let xmm = |op: u32| {
            let reg = insn.op_register(op);
            reg.is_xmm().then(|| reg.number())
         };
         let moves = matches!(
            mnemonic,
            Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu | Mnemonic::Movdqa
         );
         let base = Reg::try_from(insn.memory_base().full_register().number()).ok();
         let plain = insn.memory_index() == Register::None && insn.memory_base().is_gpr64();
         let offset = insn.memory_displacement64().cast_signed() as isize;
         match (insn.op0_kind(), insn.op1_kind()) {
            (OpKind::Register, OpKind::Memory) if moves && plain => {
               Some(VectorMove {
                  load: true,
                  vreg: xmm(0)?,
                  base: base?,
                  offset,
                  len: 16,
               })
            },
            (OpKind::Memory, OpKind::Register) if moves && plain => {
               Some(VectorMove {
                  load: false,
                  vreg: xmm(1)?,
                  base: base?,
                  offset,
                  len: 16,
               })
            },
            (OpKind::Register, _) => {
               Some(VectorMove {
                  load:   true,
                  vreg:   xmm(0)?,
                  base:   0,
                  offset: 0,
                  len:    0,
               })
            },
            _ => None,
         }
      },
      Native::Arm64(Insn::Other(word)) => {
         let vreg = (word & 31) as usize;
         let base = ((word >> 5) & 31) as Reg;
         let scaled = (((word >> 10) & 0xFFF) as isize) * 16;
         let unscaled = ((((word >> 12) & 0x1FF) << 23).cast_signed() >> 23) as isize;
         let pair = ((((word >> 15) & 0x7F) << 25).cast_signed() >> 25) as isize * 16;
         let (load, offset, len) = match word {
            _ if word & 0xFFC0_0000 == 0x3D80_0000 => (false, scaled, 16),
            _ if word & 0xFFC0_0000 == 0x3DC0_0000 => (true, scaled, 16),
            _ if word & 0xFFE0_0C00 == 0x3C80_0000 => (false, unscaled, 16),
            _ if word & 0xFFE0_0C00 == 0x3CC0_0000 => (true, unscaled, 16),
            _ if word & 0xFFC0_0000 == 0xAD00_0000 => (false, pair, 32),
            _ if word & 0xFFC0_0000 == 0xAD40_0000 => (true, pair, 32),
            _ => return None,
         };
         Some(VectorMove {
            load,
            vreg,
            base,
            offset,
            len,
         })
      },
      _ => None,
   }
}

/// The element width of an x86 `rep movs` string copy.
fn rep_width(image: &Image<'_>, step: &Step) -> Option<usize> {
   let width = match step.native {
      Native::X86(iced_x86::Mnemonic::Movsb) => 1,
      Native::X86(iced_x86::Mnemonic::Movsq) => 8,
      _ => return None,
   };
   x86_insn(image, step)
      .is_some_and(|insn| insn.has_rep_prefix())
      .then_some(width)
}

fn x86_insn(image: &Image<'_>, step: &Step) -> Option<iced_x86::Instruction> {
   let code = image.read(step.at, usize::from(step.len))?;
   let insn =
      iced_x86::Decoder::with_ip(64, code, step.at as u64, iced_x86::DecoderOptions::NONE).decode();
   (!insn.is_invalid()).then_some(insn)
}

/// The register holding the index of a jump-table load in `step`: x86
/// `movsxd r, [table + index * 4]` or an arm64 register-offset load.
fn table_index(image: &Image<'_>, step: &Step) -> Option<[Reg; 2]> {
   match step.native {
      Native::X86(iced_x86::Mnemonic::Movsxd) => {
         let index = x86_insn(image, step)?.memory_index().full_register();
         if !index.is_gpr64() {
            return None;
         }
         let index = Reg::try_from(index.number()).ok()?;
         Some([index; 2])
      },
      Native::Arm64(Insn::LoadReg { rn, rm, .. }) => Some([rn, rm]),
      Native::Arm64(Insn::Other(word))
         if word & 0x3F20_0C00 == 0x3820_0800 && word & 0x00C0_0000 != 0 =>
      {
         Some([((word >> 5) & 31) as Reg, ((word >> 16) & 31) as Reg])
      },
      _ => None,
   }
}

/// Where `send` keeps its request's fields. It moves the headers out whole
/// right after the call that starts the `reqwest` request from the method and
/// URL, and dispatches on the body's tag through a jump table, indexed by the
/// tag itself or, on 2.0.100825, by the tag less the empty body's. 2.0.101557
/// copies the headers with `rep movsq` or vector loads, and its arm64 builds
/// compare the tag in a chain with no jump table.
fn request_layout(ix: &Index<'_>, steps: &[Step]) -> Found<RequestLayout> {
   let isa = ix.isa;
   let (Some(req), Some(len), Some(method_arg), Some(url_arg)) =
      (isa.arg(1), isa.arg(2), isa.slot_arg(1), isa.slot_arg(2))
   else {
      return Err("no argument registers".to_owned());
   };
   let mut walk = RequestWalk {
      regs:  [None; 32],
      vregs: [None; 32],
      frame: HashMap::new(),
      end:   0,
   };
   walk.set(req, Some(Held::Field(0)));
   walk.set(isa.sp(), Some(Held::Frame(0)));
   let mut last_call = None;
   let mut method_url = None;
   let mut dispatches = Vec::new();
   let mut compared = Vec::new();
   let mut copied = [false; HEADER_MAP_SIZE / 16];
   for (at, step) in steps.iter().enumerate() {
      walk.copies_vector(ix.image, step, &mut copied);
      let headers =
         walk.copies_headers(ix.image, step, [req, len]) || copied.iter().all(|&piece| piece);
      if headers && method_url.is_none() {
         method_url = Some(last_call);
      }
      if flow::calls(step) {
         copied = [false; HEADER_MAP_SIZE / 16];
         last_call = Some((walk.stands_for(method_arg), walk.stands_for(url_arg)));
         if !flow::probes_stack(isa, steps, at) {
            walk.call(isa);
         }
         continue;
      }
      if let Some(index) = table_index(ix.image, step) {
         dispatches.extend(index.into_iter().find_map(|reg| {
            match walk.reg(reg)? {
               Held::Value(at) => Some((at, 0)),
               Held::Less(at, by) => Some((at, by)),
               _ => None,
            }
         }));
      }
      compared.extend(walk.tests_niche(step));
      if let Some(moved) = vector_move(ix.image, step) {
         walk.vector(moved);
      }
      let niche = walk.niche(ix.image, step);
      walk.step(isa, step);
      if let Some((reg, held)) = niche {
         walk.set(reg, Some(held));
      }
   }

   let Some(Some((Some(method), Some(url)))) = method_url else {
      return Err(format!(
         "the request call takes {method_url:x?}, not a method and URL"
      ));
   };
   if dispatches.is_empty() {
      dispatches = compared;
   }
   dispatches.sort_unstable();
   dispatches.dedup();
   let [(body, empty_tag)] = dispatches[..] else {
      return Err(format!("{dispatches:#x?} could each be the body's tag"));
   };
   // The runtime takes a reference to each field, so they must not overlap.
   let mut fields = [
      (0, HEADER_MAP_SIZE),
      (body, BODY_SIZE),
      (url, STRING_SIZE),
      (method, STRING_SIZE),
   ];
   fields.sort_unstable();
   if fields
      .windows(2)
      .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
      || fields.iter().any(|&(offset, _)| !offset.is_multiple_of(8))
   {
      return Err(format!(
         "body {body:#x}, url {url:#x} and method {method:#x} overlap"
      ));
   }
   let size = walk.end.next_multiple_of(8);
   if let Some(&(offset, len)) = fields.last()
      && offset + len > size
   {
      return Err(format!("send reads the request only to {size:#x}"));
   }
   Ok(RequestLayout {
      body,
      empty_tag,
      url,
      method,
      size,
   })
}

/// How `poll` returns its response, from the stores through its result slot:
/// a streamed result stores its body's kind, data and `dyn Stream` vtable at
/// [`STREAMED_BODY`], then the status past them.
fn response_layout(ix: &Index<'_>, steps: Vec<Step>) -> Found<ResponseLayout> {
   let Some(slot) = ix.isa.slot() else {
      return Err("no result slot register".to_owned());
   };
   let steps = parked_slots(ix, seeded_steps(ix, steps, &[(slot, 0)]));
   let regs = regs_of(ix, &steps);
   let spills = result_spills(ix, &steps, &regs);
   let result_offset = |value: Val| {
      match value {
         Val::Spilled { slot, bias } => spills.get(&slot).map(|&at| at + bias),
         _ => arg_offset(value),
      }
   };
   let writes = writes_into(ix, &steps, &regs, result_offset);
   let size = writes
      .iter()
      .filter_map(|&(at, len, _)| usize::try_from(at).ok().map(|at| at + len))
      .max()
      .unwrap_or(0);
   // Every result stores at least its tag, so no store means the walk lost
   // the slot, and guessing a layout would hand Discord a short result.
   if size == 0 {
      return Err("poll stores nothing through its result slot".to_owned());
   }
   if size <= BUFFERED_RESULT_SIZE {
      return Ok(ResponseLayout::Buffered);
   }
   let word_at = |at: usize| {
      writes
         .iter()
         .find(|&&(to, len, _)| usize::try_from(to) == Ok(at) && len == 8)
         .map(|&(_, _, value)| value)
   };
   let body = word_at(STREAMED_BODY).is_some()
      && word_at(STREAMED_BODY + 8).is_some()
      && matches!(word_at(STREAMED_BODY + 16), Some(Val::Addr(vtable)) if stream_vtable(ix.image, vtable));
   let mut statuses = writes
      .iter()
      .filter(|&&(_, len, _)| len == 2)
      .filter_map(|&(at, ..)| usize::try_from(at).ok())
      .filter(|&at| at >= STREAMED_BODY + 0x28)
      .collect::<Vec<_>>();
   statuses.sort_unstable();
   statuses.dedup();
   match statuses[..] {
      [status] if body && size <= STREAMED_RESULT_SIZE && status.is_multiple_of(2) => {
         Ok(ResponseLayout::Streamed { status })
      },
      _ => {
         Err(format!(
            "poll writes {size:#x} bytes of its result (stream body {body}, statuses \
             {statuses:#x?})"
         ))
      },
   }
}

/// `steps` with each reload of a frame slot that a straight run above it
/// stored the result slot into turned into the result slot itself. x86
/// macOS's `poll` on 2.0.101321 parks it there across a call while it
/// borrows its register, and stores other values in that slot elsewhere.
fn parked_slots(ix: &Index<'_>, mut steps: Vec<Step>) -> Vec<Step> {
   let sp = ix.isa.sp();
   let targets = steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Branch(target) | Op::Jump(target) => Some(target),
            _ => None,
         }
      })
      .collect::<HashSet<_>>();
   let regs = regs_of(ix, &steps);
   let frame = |at: usize, base: Reg, offset: isize| {
      match regs[at][usize::from(base)] {
         value @ Val::Stack(slot) if arg_offset(value).is_none() => Some(slot + offset),
         _ => None,
      }
   };
   let mut reloads = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let Op::Store {
         value: Value::Reg(value),
         base,
         offset,
         size: 8,
      } = step.op
      else {
         continue;
      };
      let (Some(slot), Some(parked)) = (
         frame(at, base, offset),
         arg_offset(regs[at][usize::from(value)]),
      ) else {
         continue;
      };
      for (next, step) in steps.iter().enumerate().skip(at + 1) {
         if targets.contains(&step.at)
            || matches!(step.op, Op::Jump(_) | Op::Ret)
            || flow::jumps_away(step)
         {
            break;
         }
         match step.op {
            Op::Load {
               reg,
               base,
               offset,
               size: 8,
            } if frame(next, base, offset) == Some(slot) => {
               if let Val::Stack(top) = regs[next][usize::from(sp)] {
                  reloads.push((next, reg, ARG + parked - top));
               }
            },
            Op::Store {
               base, offset, size, ..
            } if frame(next, base, offset)
               .is_some_and(|to| to < slot + 8 && slot < to + isize::from(size)) =>
            {
               break;
            },
            _ => {},
         }
      }
   }
   for (at, reg, offset) in reloads {
      steps[at].op = Op::Offset {
         reg,
         base: sp,
         offset,
      };
   }
   steps
}

/// Every store, vector store and constant-length copy whose base `to`
/// places, as `(offset, length, value written)`.
fn writes_into(
   ix: &Index<'_>,
   steps: &[Step],
   regs: &[Regs],
   to: impl Fn(Val) -> Option<isize>,
) -> Vec<(isize, usize, Val)> {
   let mut writes = Vec::new();
   for copy in copies(ix, steps, regs) {
      if let Some(at) = to(copy.dest) {
         writes.push((at, copy.len, Val::Unknown));
      }
   }
   for (at, step) in steps.iter().enumerate() {
      let into = |base: Reg| to(regs[at][usize::from(base)]);
      let value = |reg: Reg| regs[at][usize::from(reg)];
      match step.op {
         Op::Store {
            value: written,
            base,
            offset,
            size,
         } => {
            let Some(base) = into(base) else {
               continue;
            };
            let written = match written {
               Value::Reg(reg) => value(reg),
               Value::Imm(imm) => Val::Imm(imm),
            };
            writes.push((base + offset, usize::from(size), written));
         },
         Op::StorePair {
            values,
            base,
            offset,
            size,
         } => {
            let Some(base) = into(base) else {
               continue;
            };
            for (word, reg) in [0, isize::from(size)].into_iter().zip(values) {
               writes.push((base + offset + word, usize::from(size), value(reg)));
            }
         },
         _ => {
            if let Some(moved) = vector_move(ix.image, step)
               && !moved.load
               && let Some(base) = into(moved.base)
            {
               writes.push((base + moved.offset, moved.len, Val::Unknown));
            }
         },
      }
   }
   writes
}

/// The frame slots holding `poll`'s result slot, by the offset into the
/// result each points at.
///
/// x86 macOS's `poll` spills the result slot to its frame on entry and
/// reloads it before it stores the response, so a reload of a slot that held
/// nothing else addresses the result too. A slot any other write reaches is
/// left out.
fn result_spills(ix: &Index<'_>, steps: &[Step], regs: &[Regs]) -> HashMap<isize, isize> {
   let frame = |value: Val| {
      match value {
         Val::Stack(at) if arg_offset(value).is_none() => Some(at),
         _ => None,
      }
   };
   let writes = writes_into(ix, steps, regs, frame);
   let mut held = HashMap::<isize, isize>::new();
   for &(to, len, value) in &writes {
      if len == 8
         && let Some(into) = arg_offset(value)
      {
         held.entry(to).or_insert(into);
      }
   }
   held.retain(|&slot, &mut into| {
      writes.iter().all(|&(to, len, value)| {
         let overlaps =
            to < slot + 8 && isize::try_from(len).ok().is_none_or(|len| slot < to + len);
         !overlaps || to == slot && len == 8 && arg_offset(value) == Some(into)
      })
   });
   held
}

/// Whether `vtable` reads as a `dyn Stream`'s: `[drop, size, align,
/// poll_next, size_hint]`.
fn stream_vtable(image: &Image<'_>, vtable: usize) -> bool {
   let read = |at: usize| image.read_usize(vtable.checked_add(at)?);
   let (Some(drop_fn), Some(size), Some(align), Some(poll_next), Some(size_hint)) =
      (read(0), read(8), read(16), read(24), read(32))
   else {
      return false;
   };
   // `size_hint` and `drop` can be leaf functions, which Win64's unwind
   // table leaves out (build 2383's `size_hint` stores and returns).
   image.is_code(drop_fn)
      && image.is_function(poll_next)
      && image.is_code(size_hint)
      && (1..=0x1000).contains(&size)
      && align.is_power_of_two()
      && align <= 64
}

/// The host's `(__rust_alloc, __rust_dealloc)` on arm64, from `alloc_or_oom`.
///
/// Its first call reaches `__rust_alloc`, and `__rust_dealloc` negates the
/// size for its live-bytes counter. It follows `__rust_alloc`, or on newer
/// macOS builds loads the allocator state that `__rust_alloc`'s first callee
/// reads.
pub fn host_allocator(ix: &Index<'_>, alloc_or_oom: usize) -> Found<(usize, usize)> {
   let image = ix.image;
   let first_call = |func: &Func<'_>| {
      func.flat_steps().iter().find_map(|step| {
         match step.op {
            Op::Call(target) if image.is_function(target) => Some(target),
            _ => None,
         }
      })
   };
   let alloc = first_call(&ix.func(alloc_or_oom)?).ok_or("alloc_or_oom calls no allocator")?;
   let frees = |start: usize, end: usize| frees(ix, start, end);
   let (_, end) = image
      .function_bounds(alloc)
      .ok_or("__rust_alloc has no bounds")?;
   // Windows links range extension thunks between the two, two of them and
   // alignment padding on arm64 2.0.101557.
   let mut after = end;
   while thunk_target(image, after).is_some() {
      after += 12;
   }
   while after % 16 != 0 && image.read(after, 4) == Some(&[0; 4]) {
      after += 4;
   }
   if let Some((next, next_end)) = image.function_bounds(after)
      && next == after
      && frees(next, next_end)
   {
      return Ok((alloc, next));
   }
   // Windows arm64 leaves the gate, a leaf, out of `.pdata`.
   let first_leaf_call = |func: &Func<'_>| {
      func.flat_steps().iter().find_map(|step| {
         match step.op {
            Op::Call(target) if ix.func(target).is_ok() => Some(target),
            _ => None,
         }
      })
   };
   let state = ix
      .func(alloc)
      .ok()
      .as_ref()
      .and_then(first_leaf_call)
      .and_then(|gate| {
         ix.func(gate).ok()?.steps().iter().find_map(|step| {
            match step.op {
               Op::Global {
                  target,
                  store: false,
               } => Some(target),
               _ => None,
            }
         })
      })
      .ok_or_else(|| format!("__rust_alloc {alloc:#x} reads no allocator state"))?;
   let found = ix
      .loaders(state..state + 1)
      .into_iter()
      .filter(|func| frees(func.start, func.end))
      .map(|func| func.start)
      .collect::<Vec<_>>();
   match found[..] {
      [dealloc] => Ok((alloc, dealloc)),
      _ => {
         Err(format!(
            "__rust_alloc {alloc:#x} state {state:#x} has deallocs {found:#x?}"
         ))
      },
   }
}

/// Whether the arm64 `[start, end)` frees as the host's `__rust_dealloc` does,
/// negating the size (`neg x, size` before an add, or on Windows `sub x, x,
/// size` inside the exclusive loop) for its live-bytes counter.
pub(crate) fn frees(ix: &Index<'_>, start: usize, end: usize) -> bool {
   let image = ix.image;
   let negates = op::decode(image, ix.isa, start, end).iter().any(|step| {
      let Native::Arm64(Insn::Other(word)) = step.native else {
         return false;
      };
      let in_place = word & 0xFFE0_FC00 == 0xCB00_0000 && word & 0x1F == (word >> 5) & 0x1F;
      word & 0xFFE0_FFE0 == 0xCB00_03E0 || image.format == Format::Pe && in_place
   });
   negates && counts_down(ix, start, end)
}

/// Whether `[start, end)` counts freed bytes down with an atomic: an x86
/// `lock`ed instruction, or on arm64 one in the function or in the outline
/// atomics helper Linux builds reach through a stub and up to two more jumps.
fn counts_down(ix: &Index<'_>, start: usize, end: usize) -> bool {
   let atomic = |step: &Step| {
      matches!(step.op, Op::Atomic { .. })
         || matches!(step.native, Native::X86(_))
            && x86_insn(ix.image, step).is_some_and(|insn| insn.has_lock_prefix())
   };
   let steps = match ix.func(start) {
      Ok(func) if ix.isa == Isa::Aarch64 => func.flat_steps(),
      _ => op::decode(ix.image, ix.isa, start, end),
   };
   steps.iter().any(|step| {
      atomic(step)
         || match step.op {
            Op::Call(target) | Op::Jump(target) if ix.isa == Isa::Aarch64 => {
               let mut target = target;
               for _ in 0..3 {
                  let head = op::decode_head(ix.image, ix.isa, target, target + 12 * 4, 12);
                  let exit = head
                     .iter()
                     .position(|step| matches!(step.op, Op::Ret | Op::Jump(_)))
                     .map_or(head.len(), |at| at + 1);
                  let head = &head[..exit];
                  if head.iter().any(atomic) {
                     return true;
                  }
                  match head.last().map(|step| step.op) {
                     Some(Op::Jump(next)) => target = next,
                     _ => return false,
                  }
               }
               false
            },
            _ => false,
         }
   })
}

/// The host's `(__rust_alloc, __rust_dealloc)` on x86, from `send` and the
/// callee boxing its future, when both hand their implementation the same
/// global allocator static.
fn x86_allocator(ix: &Index<'_>, send: &Func<'_>, boxer: usize) -> (Option<usize>, Option<usize>) {
   let alloc = x86_alloc(ix, boxer);
   let dealloc =
      x86_dealloc(ix, send).or_else(|| alloc.and_then(|alloc| dealloc_sharing(ix, alloc)));
   match (alloc, dealloc) {
      (Some(alloc), Some(dealloc))
         if allocator_static(ix, dealloc)
            .is_none_or(|global| !allocator_statics(ix, alloc).contains(&global)) =>
      {
         (None, None)
      },
      pair => pair,
   }
}

/// The callees of `func`, each once, in call order.
fn callees(ix: &Index<'_>, func: &Func<'_>) -> Vec<usize> {
   let mut seen = Vec::new();
   for callee in func.calls() {
      if ix.image.is_function(callee) && !seen.contains(&callee) {
         seen.push(callee);
      }
   }
   seen
}

/// `func` when it is at most `max` bytes long.
fn small<'ix>(ix: &'ix Index<'ix>, func: usize, max: usize) -> Option<Func<'ix>> {
   ix.function(func).filter(|func| func.size() <= max)
}

/// `__rust_alloc(size, align)`, reached from `boxer`.
///
/// Some call in `boxer` or a small callee passes the future's alignment, a
/// constant 8, in an argument register. Win64 builds make that the call to
/// `__rust_alloc`, System V ones a call to `Layout` wrappers that forward to
/// it, so small callees are followed breadth-first to the first function
/// shaped like `__rust_alloc`: its first call, whether the allocator is set
/// up, is followed by `test al, al`. Bool helpers share that shape, so the
/// first level with any must have exactly one.
fn x86_alloc(ix: &Index<'_>, boxer: usize) -> Option<usize> {
   let boxer = ix.function(boxer)?;
   let mut frontier = Vec::new();
   let window = callees(ix, &boxer)
      .into_iter()
      .filter_map(|callee| small(ix, callee, 0x60));
   for func in std::iter::once(boxer).chain(window) {
      let steps = func.steps();
      let regs = regs_of(ix, &steps);
      for (at, step) in steps.iter().enumerate() {
         let aligned = (0..2)
            .filter_map(|arg| ix.isa.arg(arg))
            .any(|arg| regs[at][usize::from(arg)] == Val::Imm(8));
         if let Op::Call(callee) = step.op
            && aligned
            && ix.image.is_function(callee)
         {
            frontier.push(callee);
         }
      }
   }
   for _ in 0..3 {
      let mut found = frontier
         .iter()
         .copied()
         .filter(|&func| checks_allocator(ix, func))
         .collect::<Vec<_>>();
      found.sort_unstable();
      found.dedup();
      match found[..] {
         [] => {},
         [alloc] => return Some(alloc),
         _ => return None,
      }
      frontier = frontier
         .iter()
         .filter_map(|&func| small(ix, func, 0x60))
         .flat_map(|func| callees(ix, &func))
         .collect();
   }
   None
}

/// Whether the first call in `func` is followed by `test al, al`. Linux
/// builds since 2026-11-26 put a one-byte `ret` shim right before
/// `__rust_alloc`, so the read stops at the function's end, and 2.0.101557
/// loads the allocator's state before that call, which lands it at +0x20.
fn checks_allocator(ix: &Index<'_>, func: usize) -> bool {
   let end = ix
      .image
      .function_bounds(func)
      .map_or(func + 0x30, |(_, end)| end.min(func + 0x30));
   let Some(call) = op::decode_head(ix.image, ix.isa, func, end, 16)
      .into_iter()
      .find(flow::calls)
   else {
      return false;
   };
   let next = call.at + usize::from(call.len);
   op::decode_head(ix.image, ix.isa, next, next + 15, 1)
      .first()
      .and_then(|test| x86_insn(ix.image, test))
      .is_some_and(|test| {
         test.mnemonic() == iced_x86::Mnemonic::Test
            && test.op0_register() == iced_x86::Register::AL
            && test.op1_register() == iced_x86::Register::AL
      })
}

/// Follows `send` to the request builder helper and its leaf `Method::drop`,
/// a tail call `__rust_dealloc(ptr, size, 1)` that sets only the alignment
/// argument. Other leaves end the same way, so the target must also count
/// the freed bytes down.
fn x86_dealloc(ix: &Index<'_>, send: &Func<'_>) -> Option<usize> {
   let align = ix.isa.arg(2)?;
   callees(ix, send)
      .into_iter()
      .filter_map(|callee| small(ix, callee, 0x400))
      .flat_map(|helper| helper.steps())
      .filter_map(|step| {
         match step.op {
            Op::Call(leaf) if ix.image.is_code(leaf) => Some(leaf),
            _ => None,
         }
      })
      .find_map(|leaf| {
         let steps = op::decode(ix.image, ix.isa, leaf, leaf + 0x30);
         steps.iter().enumerate().find_map(|(at, step)| {
            if !matches!(step.op, Op::Imm { reg, value: 1 } if reg == align) {
               return None;
            }
            // A size-optimized leaf may load the pointer between the two.
            let after = step.at + usize::from(step.len);
            steps[at + 1..]
               .iter()
               .take_while(|step| step.at < after + 8)
               .find_map(|step| {
                  match step.op {
                     Op::Jump(dealloc)
                        if ix.image.is_function(dealloc)
                           && counts_down(ix, dealloc, dealloc + 0x40) =>
                     {
                        Some(dealloc)
                     },
                     _ => None,
                  }
               })
         })
      })
}

/// `__rust_dealloc`, from the other allocator shims that load `alloc`'s
/// global allocator static.
///
/// System V builds free request bodies through wrappers [`x86_dealloc`] does
/// not reach. `alloc` hands the global allocator static to its implementation
/// in the first argument, and so does `__rust_dealloc`, without `alloc`'s
/// set-up check and counting the freed bytes down after. Linux build 2233
/// emits the two 0x45 bytes apart, later builds 0x2ce8. Windows 2.0.101557
/// inlines it into hundreds of callers, where the shim itself is the function
/// right after `alloc`.
fn dealloc_sharing(ix: &Index<'_>, alloc: usize) -> Option<usize> {
   let arg0 = ix.isa.arg(0)?;
   let mut found = allocator_statics(ix, alloc)
      .into_iter()
      .flat_map(|global| ix.loads_of(global..global + 1))
      .filter(|&(site, _)| {
         op::decode_head(ix.image, ix.isa, site, site + 15, 1)
            .first()
            .is_some_and(|step| matches!(step.op, Op::Addr { reg, .. } if reg == arg0))
      })
      .filter_map(|(site, _)| Some(ix.image.function_bounds(site)?.0))
      .filter(|&func| {
         func != alloc && !checks_allocator(ix, func) && counts_down(ix, func, func + 0x40)
      })
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   if let [dealloc] = found[..] {
      return Some(dealloc);
   }
   let (_, end) = ix.image.function_bounds(alloc)?;
   found
      .into_iter()
      .find(|&func| (end..=end.next_multiple_of(16)).contains(&func))
}

/// The global allocator static an allocator shim hands its implementation:
/// the first address it loads into the first argument register.
fn allocator_static(ix: &Index<'_>, shim: usize) -> Option<usize> {
   allocator_statics(ix, shim).first().copied()
}

/// Every address an allocator shim loads into the first argument register.
/// 2.0.101557's `__rust_alloc` hands its set-up check one static before the
/// allocator its `__rust_dealloc` shares.
fn allocator_statics(ix: &Index<'_>, shim: usize) -> Vec<usize> {
   let Some(arg0) = ix.isa.arg(0) else {
      return Vec::new();
   };
   let mut statics = Vec::new();
   for step in op::decode(ix.image, ix.isa, shim, shim + 0x40) {
      if let Op::Addr { reg, target } = step.op
         && reg == arg0
         && !statics.contains(&target)
      {
         statics.push(target);
      }
   }
   statics
}

/// What plugin requests sent through Discord's transport need beside the transport itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PluginRequests {
   pub extras:           RequestExtras,
   pub context:          crate::locate::tokio::TokioContext,
   /// `drop_in_place` of a streamed response.
   pub response_drop:    usize,
   /// The `dyn Transport` vtable of the API transport, which lives in an `Arc`.
   pub transport_vtable: usize,
   /// The body stream's `poll_next`, seen building an error at [`ERROR_AT`] as known.
   pub error_built_in:   usize,
}

/// [`PluginRequests`] for `http`'s transport, whose responses must be streamed: only those have
/// their drop glue located.
pub fn plugin_requests(ix: &Index<'_>, http: &HttpTransport) -> Found<PluginRequests> {
   match &http.response {
      Ok(ResponseLayout::Streamed { .. }) => {},
      Ok(ResponseLayout::Buffered) => {
         return Err("buffered responses have no located drop glue".to_owned());
      },
      Err(why) => return Err(format!("responses are not understood: {why}")),
   }
   Ok(PluginRequests {
      extras:           RequestExtras::of(http.request)?,
      context:          crate::locate::tokio::tokio_context(ix)?,
      response_drop:    response_drop(ix)?,
      transport_vtable: transport_arc(ix, http)?,
      error_built_in:   transport_error(ix)?,
   })
}

/// Where `poll`'s result keeps the transport's error after a `u64` tag of 2 (a body stream's item
/// after a tag of 1): a `String` message, then a kind byte at [`ERROR_KIND`].
pub const ERROR_AT: usize = 8;
pub const ERROR_KIND: usize = 24;

/// The message a body stream builds its error from once the response stalls.
const STALLED: &[u8] = b"the response stalled past its idle timeout";

/// The body stream's `poll_next`, seen building its stall error at [`ERROR_AT`].
///
/// It calls a builder with the message, its length and the error's place, then a kind byte is
/// stored past the message, there or in the builder.
pub fn transport_error(ix: &Index<'_>) -> Found<usize> {
   let sret = ix.isa.sret();
   let len = STALLED.len() as u64;
   let at = ERROR_AT.cast_signed();
   let kind = at + ERROR_KIND.cast_signed();
   let stores_kind = |steps: &[Step], regs: &[Regs], from: usize| {
      steps.iter().zip(regs).skip(from).any(|(step, regs)| {
         matches!(step.op, Op::Store { base, offset, size: 1, .. }
            if arg_offset(regs[usize::from(base)]).is_some_and(|into| into + offset == kind))
      })
   };
   let mut found = Vec::new();
   for poll_next in ix.literal(STALLED).iter() {
      let steps = seeded_steps(ix, poll_next.flat_steps(), &[(sret, 0)]);
      let regs = regs_of(ix, &steps);
      let built = steps.iter().zip(&regs).enumerate().any(|(index, (step, held))| {
         let Op::Call(builder) = step.op else {
            return false;
         };
         let mut into = None;
         let mut message = false;
         let mut length = false;
         for (reg, value) in held.iter().enumerate().take(16) {
            match *value {
               Val::Imm(imm) if imm == len => length = true,
               Val::Addr(_) => message = true,
               value if arg_offset(value) == Some(at) => into = Reg::try_from(reg).ok(),
               _ => {},
            }
         }
         let Some(into) = into.filter(|_| message && length) else {
            return false;
         };
         let builds_kind = |builder: &Func<'_>| {
            let steps = seeded_steps(ix, builder.flat_steps(), &[(into, at)]);
            let regs = regs_of(ix, &steps);
            stores_kind(&steps, &regs, 0)
         };
         // 2.0.101557 tail-calls a builder shared by every kind, passing the kind.
         let shared = |builder: &Func<'_>| {
            builder.steps().iter().find_map(|step| {
               match step.op {
                  Op::Jump(target) if !(builder.start..builder.end).contains(&target) => {
                     small(ix, target, 0x100)
                  },
                  _ => None,
               }
            })
         };
         stores_kind(&steps, &regs, index + 1)
            || small(ix, builder, 0x100).is_some_and(|builder| {
               builds_kind(&builder) || shared(&builder).is_some_and(|shared| builds_kind(&shared))
            })
      });
      if built {
         found.push(poll_next.start);
      }
   }
   crate::only(found, "body streams building their stall error as known")
}

/// The `dyn Transport` vtable whose transport is built in an `Arc`, so a reference taken through
/// its strong count keeps it alive after Discord swaps in a fresh connection pool.
///
/// The function loading the vtable, or a small callee, allocates the `ArcInner` (two counts, then
/// the transport at its alignment), where a `Box` would allocate the transport's size alone.
pub fn transport_arc(ix: &Index<'_>, http: &HttpTransport) -> Found<usize> {
   let args = [ix.isa.arg(0), ix.isa.arg(1)];
   let allocates = |func: &Func<'_>, bytes: u64| {
      let steps = func.flat_steps();
      let regs = regs_of(ix, &steps);
      steps.iter().zip(&regs).any(|(step, regs)| {
         flow::calls(step)
            && args
               .iter()
               .flatten()
               .any(|&reg| regs[usize::from(reg)] == Val::Imm(bytes))
      })
   };
   let mut found = Vec::new();
   for &slot in &http.send_slots {
      let vtable = slot - 24;
      let inner = ix
         .image
         .read_usize(vtable + 8)
         .zip(ix.image.read_usize(vtable + 16))
         .and_then(|(size, align)| arc_inner_size(size, align));
      let Some(inner) = inner.map(|inner| inner as u64) else {
         continue;
      };
      // Builders are a move and an allocation.
      let built = ix.loaders(vtable..vtable + 1).iter().any(|loader| {
         allocates(loader, inner)
            || callees(ix, loader).into_iter().any(|callee| {
               small(ix, callee, 0x200).is_some_and(|callee| allocates(&callee, inner))
            })
      });
      if built {
         found.push(vtable);
      }
   }
   // Codegen units that each built the transport keep their own copy of its vtable, holding
   // the same `send`, size and alignment, so any copy describes the `Arc` alike.
   let layout = |vtable: usize| {
      (
         ix.image.read_usize(vtable + 8),
         ix.image.read_usize(vtable + 16),
      )
   };
   found.sort_unstable();
   if found.iter().all(|&vtable| layout(vtable) == layout(found[0])) {
      found.truncate(1);
   }
   crate::only(found, "transport vtables built in an Arc")
}

/// The size of an `ArcInner` holding `size` bytes aligned to `align`: two counts, then the value
/// at its alignment, padded.
#[must_use]
pub fn arc_inner_size(size: usize, align: usize) -> Option<usize> {
   if !align.is_power_of_two() {
      return None;
   }
   16usize
      .next_multiple_of(align)
      .checked_add(size)?
      .checked_next_multiple_of(align.max(8))
}

/// A source file only the crate handing responses to Discord's API client panics from, whose
/// functions take a response's body and drop it.
const RESPONSE_SOURCE: &str = "net-seam/src/response.rs";

/// `drop_in_place` of the streamed response `poll` hands back.
///
/// The glue hands only fields of its argument to calls, each to a drop of its own: the headers at
/// [`STREAMED_HEADERS`] first (the timings and status before them need none) and the body at
/// [`STREAMED_BODY`] to a body drop `net-seam`'s response module calls. Every codegen unit has its
/// own copy, so every match must drop the same fields.
pub fn response_drop(ix: &Index<'_>) -> Found<usize> {
   let arg = ix.isa.arg(0).ok_or("no argument register")?;
   // Windows leaves leaf drops out of `.pdata`, so callees aren't checked as function starts.
   let mut bodies = ix
      .source(RESPONSE_SOURCE)
      .iter()
      .flat_map(Func::calls)
      .collect::<Vec<_>>();
   bodies.sort_unstable();
   bodies.dedup();
   if bodies.is_empty() {
      return Err(format!("nothing panics in {RESPONSE_SOURCE}"));
   }
   let mut found = Vec::<(usize, Vec<usize>)>::new();
   for body in bodies {
      for glue in ix.funcs(ix.call_sites(body)).iter() {
         // Drop glue is a few field drops.
         if glue.size() > 0x100 || found.iter().any(|(start, _)| *start == glue.start) {
            continue;
         }
         let Some(mut calls) = drops_response(ix, glue, arg) else {
            continue;
         };
         calls.sort_unstable();
         let mut targets = calls.iter().map(|&(_, target)| target).collect::<Vec<_>>();
         targets.sort_unstable();
         targets.dedup();
         // Each owning field is of its own type.
         if calls.first().map(|&(offset, _)| offset) == Some(STREAMED_HEADERS)
            && calls.contains(&(STREAMED_BODY, body))
            && targets.len() == calls.len()
         {
            found.push((glue.start, calls.iter().map(|&(offset, _)| offset).collect()));
         }
      }
   }
   found.sort_unstable();
   let Some((first, fields)) = found.first() else {
      return Err("no function drops a response's headers and body".to_owned());
   };
   if let Some((other, theirs)) = found.iter().find(|(_, theirs)| theirs != fields) {
      return Err(format!(
         "response drops {first:#x} and {other:#x} drop fields {fields:x?} and {theirs:x?}"
      ));
   }
   Ok(*first)
}

/// `steps` with each reload of a frame slot holding the argument, or a field's address in it,
/// turned into that address, which [`regs_of`] then follows.
fn reload_spills(ix: &Index<'_>, mut steps: Vec<Step>, regs: &[Regs]) -> Vec<Step> {
   let spills = result_spills(ix, &steps, regs);
   if spills.is_empty() {
      return steps;
   }
   let sp = ix.isa.sp();
   for (step, regs) in steps.iter_mut().zip(regs) {
      if let Op::Load {
         reg,
         base,
         offset,
         size: 8,
      } = step.op
         && let Val::Stack(slot) = regs[usize::from(base)]
         && arg_offset(Val::Stack(slot)).is_none()
         && let Some(&into) = spills.get(&(slot + offset))
         && let Val::Stack(now) = regs[usize::from(sp)]
      {
         step.op = Op::Offset {
            reg,
            base: sp,
            offset: crate::locate::ARG + into - now,
         };
      }
   }
   steps
}

/// Each field `glue` hands to a call and the callee, when every one lies inside a streamed
/// response, at least three of them, among them its headers and body. Calls handed anything else
/// are unwinding pads resuming the panic.
fn drops_response(ix: &Index<'_>, glue: &Func<'_>, arg: Reg) -> Option<Vec<(usize, usize)>> {
   let steps = seeded_steps(ix, glue.flat_steps(), &[(arg, 0)]);
   let regs = regs_of(ix, &steps);
   // Unoptimized Windows glue keeps its argument in its frame across calls.
   let steps = reload_spills(ix, steps, &regs);
   let regs = regs_of(ix, &steps);
   let mut offsets = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let (Op::Call(target) | Op::Jump(target)) = step.op else {
         continue;
      };
      if (glue.start..glue.end).contains(&target) {
         continue;
      }
      let Some(offset) = arg_offset(regs[at][usize::from(arg)]) else {
         continue;
      };
      match usize::try_from(offset) {
         Ok(offset) if offset < STREAMED_RESULT_SIZE => {
            if !offsets.iter().any(|(at, _)| *at == offset) {
               offsets.push((offset, target));
            }
         },
         _ => return None,
      }
   }
   let has = |field: usize| offsets.iter().any(|(at, _)| *at == field);
   (offsets.len() >= 3 && has(STREAMED_HEADERS) && has(STREAMED_BODY)).then_some(offsets)
}

/// `Client::new`'s future poll, the one function naming the tokio runtime
/// `Client::new` insists on.
///
/// It is `poll(self, cx) -> Poll<Result<Client, E>>` with Rust's ABI: the
/// variant (0 `Ok`, 1 `Err`, 2 pending) and the client's `Arc` or the
/// error in two registers.
pub fn client_new(ix: &Index<'_>) -> Found<usize> {
   let named = ix.literal(b"Client::new must run on a tokio runtime");
   // macOS x86-64 2.0.101557 drops the message. The poll still reads the
   // status page variable and panics in `construct.rs`.
   let found = if named.is_empty() {
      ix.literal(b"DISCORD_DESKTOP_STATUS_PAGE_URL")
         .and(&ix.source("client/src/client/construct.rs"))
   } else {
      named
   };
   found.one("Client::new").map(|func| func.start)
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn arc_inners_hold_counts_then_the_value() {
      assert_eq!(arc_inner_size(192, 8), Some(208));
      assert_eq!(arc_inner_size(20, 4), Some(40));
      assert_eq!(arc_inner_size(40, 32), Some(96));
      assert_eq!(arc_inner_size(8, 3), None);
   }

   #[test]
   fn extras_follow_the_located_fields() {
      let layout = RequestLayout {
         body:      0x78,
         empty_tag: 2,
         url:       0xB0,
         method:    0xF8,
         size:      0x168,
      };
      assert_eq!(RequestExtras::of(layout), Ok(RequestExtras {
         redirect: 0x60,
         timeouts: 0xC8,
         ids:      0x110,
         route:    0x128,
         label:    0x138,
         flags:    0x160,
      }));
      assert!(RequestExtras::of(RequestLayout { size: 0x170, ..layout }).is_err());
   }
}
