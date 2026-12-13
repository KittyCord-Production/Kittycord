//! One instruction vocabulary for every ISA Discord ships, so a locator can
//! read a function's calls, address loads and field accesses without knowing
//! whether it runs on x86-64, arm64 or Thumb-2.

#[cfg(desktop_locators)]
use iced_x86::{
   ConditionCode,
   FlowControl,
   Instruction,
   InstructionInfoFactory,
   InstructionInfoOptions,
   OpAccess,
   Mnemonic,
   OpKind,
   Register,
};
use phoenix_hook::{
   arm64::{
      self,
      Insn,
   },
   image::{
      Format,
      Image,
   },
};

/// The instruction set of an image's code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isa {
   /// Windows and Linux Desktop. Win64 when `pdata` is set, System V otherwise.
   #[cfg(desktop_locators)]
   X86_64 { win64: bool },
   /// macOS Desktop, iOS and Android arm64-v8a.
   Aarch64,
   /// Android armeabi-v7a.
   Thumb2,
}

/// A general-purpose register, numbered as its ISA encodes it: `rax` 0 to
/// `r15` 15 on x86-64, `x0` to `x30` on arm64 with 31 for `sp`/`xzr`, `r0` to
/// `r15` on Thumb-2.
pub type Reg = u8;

impl Isa {
   /// The ISA of the code this process runs.
   #[cfg(target_arch = "x86_64")]
   pub const HOST: Self = Self::X86_64 {
      win64: cfg!(windows),
   };
   #[cfg(target_arch = "aarch64")]
   pub const HOST: Self = Self::Aarch64;
   #[cfg(target_arch = "arm")]
   pub const HOST: Self = Self::Thumb2;

   /// The register integer argument `index` arrives in, the hidden return
   /// pointer not counted.
   #[must_use]
   pub const fn arg(self, index: usize) -> Option<Reg> {
      #[cfg(desktop_locators)]
      const SYSV: [Reg; 6] = [7, 6, 2, 1, 8, 9];
      #[cfg(desktop_locators)]
      const WIN64: [Reg; 4] = [1, 2, 8, 9];
      let table: &[Reg] = match self {
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: true } => &WIN64,
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: false } => &SYSV,
         Self::Aarch64 => &[0, 1, 2, 3, 4, 5, 6, 7],
         Self::Thumb2 => &[0, 1, 2, 3],
      };
      if index < table.len() {
         Some(table[index])
      } else {
         None
      }
   }

   /// The argument, as [`Isa::arg`] and [`crate::locate::stack_arg`] count
   /// them, that integer argument `index` is when `floats` float arguments
   /// come before it: Win64 gives every argument the next place, System V and
   /// arm64 count each kind apart.
   #[must_use]
   #[cfg_attr(
      not(desktop_locators),
      expect(unused_variables, reason = "only Win64, a desktop target, counts floats")
   )]
   pub const fn int_arg(self, index: usize, floats: usize) -> usize {
      match self {
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: true } => index + floats,
         _ => index,
      }
   }

   /// The register a function returning through a slot receives it in: `x8`
   /// on arm64, the first argument elsewhere.
   #[must_use]
   pub const fn slot(self) -> Option<Reg> {
      if matches!(self, Self::Aarch64) { Some(8) } else { self.arg(0) }
   }

   /// The register argument `index` of a function returning through a slot
   /// arrives in, past the slot where it takes an argument register.
   #[must_use]
   pub const fn slot_arg(self, index: usize) -> Option<Reg> {
      if matches!(self, Self::Aarch64) { self.arg(index) } else { self.arg(index + 1) }
   }

   /// The register that reads as zero where an instruction takes a value:
   /// `xzr` on arm64, whose number is `sp`'s as a base.
   #[must_use]
   pub const fn zero(self) -> Option<Reg> {
      if matches!(self, Self::Aarch64) { Some(31) } else { None }
   }

   /// Whether a store of `value` stores zero.
   #[must_use]
   pub fn is_zero(self, value: Value) -> bool {
      match value {
         Value::Imm(imm) => imm == 0,
         Value::Reg(reg) => self.zero() == Some(reg),
      }
   }

   /// The stack pointer.
   #[must_use]
   pub const fn sp(self) -> Reg {
      match self {
         #[cfg(desktop_locators)]
         Self::X86_64 { .. } => 4,
         Self::Aarch64 => 31,
         Self::Thumb2 => 13,
      }
   }

   /// The registers a call may change, a bit per [`Reg`].
   #[must_use]
   pub const fn caller_saved(self) -> u32 {
      match self {
         // rax, rcx, rdx, rsi, rdi, r8 to r11.
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: false } => 0x0FC7,
         // rax, rcx, rdx, r8 to r11.
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: true } => 0x0F07,
         // x0 to x18 and the link register.
         Self::Aarch64 => 0x4007_FFFF,
         // r0 to r3, r12 and the link register.
         Self::Thumb2 => 0x500F,
      }
   }

   /// The register a function returns an integer in.
   #[must_use]
   pub const fn ret(self) -> Reg {
      0
   }

   /// The register the hidden pointer to a large return value arrives in.
   #[must_use]
   pub const fn sret(self) -> Reg {
      match self {
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: true } => 1,
         #[cfg(desktop_locators)]
         Self::X86_64 { win64: false } => 7,
         Self::Aarch64 => 8,
         Self::Thumb2 => 0,
      }
   }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
   Eq,
   Ne,
   Lt,
   Le,
   Gt,
   Ge,
   Lo,
   Ls,
   Hi,
   Hs,
   Any,
}

impl Cond {
   #[cfg(desktop_locators)]
   const fn x86(code: ConditionCode) -> Self {
      match code {
         ConditionCode::e => Self::Eq,
         ConditionCode::ne => Self::Ne,
         ConditionCode::l => Self::Lt,
         ConditionCode::le => Self::Le,
         ConditionCode::g => Self::Gt,
         ConditionCode::ge => Self::Ge,
         ConditionCode::b => Self::Lo,
         ConditionCode::be => Self::Ls,
         ConditionCode::a => Self::Hi,
         ConditionCode::ae => Self::Hs,
         ConditionCode::None
         | ConditionCode::o
         | ConditionCode::no
         | ConditionCode::s
         | ConditionCode::ns
         | ConditionCode::p
         | ConditionCode::np => Self::Any,
      }
   }

   const fn arm64(code: u8) -> Self {
      match code {
         0 => Self::Eq,
         1 => Self::Ne,
         2 => Self::Hs,
         3 => Self::Lo,
         8 => Self::Hi,
         9 => Self::Ls,
         10 => Self::Ge,
         11 => Self::Lt,
         12 => Self::Gt,
         13 => Self::Le,
         4..=7 | 14..=u8::MAX => Self::Any,
      }
   }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicOp {
   And,
   Or,
   Xor,
}

/// One instruction, reduced to what locators branch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
   /// A direct call, or `call [rip + slot]` through a pointer to code.
   Call(usize),
   /// An unconditional direct jump, a tail call when it leaves the function.
   Jump(usize),
   Branch(usize),
   /// `reg = target`, from `lea`, `adrp`+`add`, `adr` or `movw`+`movt`.
   Addr {
      reg:    Reg,
      target: usize,
   },
   /// `reg = base + offset`, from `lea` or `add`, taking a field's address.
   Offset {
      reg:    Reg,
      base:   Reg,
      offset: isize,
   },
   /// `reg = [base + offset]`, `size` bytes.
   Load {
      reg:    Reg,
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `reg = [base + index * scale + offset]`, `size` bytes, where the field
   /// offset or array index sits in a register.
   LoadIndexed {
      reg:    Reg,
      base:   Reg,
      index:  Reg,
      scale:  u8,
      offset: isize,
      size:   u8,
   },
   /// `[base + offset] = value`, `size` bytes.
   Store {
      value:  Value,
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `regs = [base + offset]`, two `size`-byte registers from consecutive
   /// slots, `ldp` or `ldrd`.
   LoadPair {
      regs:   [Reg; 2],
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `[base + offset] = values`, `stp` or `strd`.
   StorePair {
      values: [Reg; 2],
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `v<reg> = [base + offset]`, `size` bytes into an arm64 SIMD and FP
   /// register, numbered apart from the general ones.
   VecLoad {
      reg:    Reg,
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `[base + offset] = v<value>`, `size` bytes.
   VecStore {
      value:  Reg,
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `v<regs> = [base + offset]`, `ldp` of two SIMD and FP registers.
   VecLoadPair {
      regs:   [Reg; 2],
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `[base + offset] = v<values>`, `stp` of two SIMD and FP registers.
   VecStorePair {
      values: [Reg; 2],
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `v<reg> = [target]`, `size` bytes from a fixed address, a literal `ldr`
   /// or `adrp`+`ldr`.
   VecGlobal {
      reg:    Reg,
      target: usize,
      size:   u8,
   },
   /// A load from or store to a fixed address, `[rip + d]` or `adrp`+`ldr`.
   Global {
      target: usize,
      store:  bool,
   },
   /// `reg = imm`.
   Imm {
      reg:   Reg,
      value: u64,
   },
   /// `dst = src`.
   Move {
      dst: Reg,
      src: Reg,
   },
   Select {
      dst:       Reg,
      cond:      Cond,
      if_true:   Reg,
      if_false:  Reg,
      increment: bool,
      size:      u8,
   },
   SetCond {
      dst:  Reg,
      cond: Cond,
      size: u8,
   },
   Test {
      lhs:  Reg,
      rhs:  Value,
      size: u8,
   },
   Logic {
      op:   LogicOp,
      dst:  Reg,
      lhs:  Reg,
      src:  Value,
      size: u8,
   },
   LogicMem {
      op:     LogicOp,
      dst:    Reg,
      base:   Reg,
      offset: isize,
      size:   u8,
   },
   /// `cmp reg, imm`.
   Cmp {
      reg:   Reg,
      value: u64,
   },
   /// `cmp [base + offset], imm`, `size` bytes, a field tested in place.
   CmpMem {
      base:   Reg,
      offset: isize,
      size:   u8,
      value:  u64,
   },
   /// `test [base + offset], imm`, `size` bytes, a bit or bool tested in place.
   TestMem {
      base:   Reg,
      offset: isize,
      size:   u8,
      value:  u64,
   },
   /// An atomic access of `[base + offset]`: a `lock` prefix, an exclusive or
   /// acquire load or store, or a CAS.
   Atomic {
      base:   Reg,
      offset: isize,
   },
   Ret,
   Other,
}

impl Op {
   /// The register a store or pair store writes at `offset`, with the store's
   /// size, `(reg, offset, size)`.
   #[must_use]
   pub const fn stored_reg(self) -> Option<(Reg, isize, u8)> {
      match self {
         Self::Store {
            value: Value::Reg(reg),
            offset,
            size,
            ..
         }
         | Self::StorePair {
            values: [reg, _],
            offset,
            size,
            ..
         } => Some((reg, offset, size)),
         _ => None,
      }
   }

   /// This op with accesses through `from` made through `to` instead, `by`
   /// bytes further on.
   #[cfg(desktop_locators)]
   pub(crate) const fn rebased(mut self, from: Reg, to: Reg, by: isize) -> Self {
      if let Self::Offset { base, offset, .. }
      | Self::Load { base, offset, .. }
      | Self::LoadIndexed { base, offset, .. }
      | Self::Store { base, offset, .. }
      | Self::LoadPair { base, offset, .. }
      | Self::StorePair { base, offset, .. }
      | Self::VecLoad { base, offset, .. }
      | Self::VecStore { base, offset, .. }
      | Self::VecLoadPair { base, offset, .. }
      | Self::VecStorePair { base, offset, .. }
      | Self::CmpMem { base, offset, .. }
      | Self::TestMem { base, offset, .. }
      | Self::LogicMem { base, offset, .. }
      | Self::Atomic { base, offset } = &mut self
         && *base == from
      {
         *base = to;
         *offset += by;
      }
      self
   }
}

/// A register or immediate operand, including what a store writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
   Reg(Reg),
   Imm(u64),
}

/// An instruction at its address, with the ISA's own decoding for the picks a
/// shared [`Op`] cannot express.
#[derive(Clone, Copy, Debug)]
pub struct Step {
   pub at:        usize,
   pub len:       u8,
   pub op:        Op,
   /// The base register a pre- or post-indexed access, `push` or `pop` moves
   /// after it, and by how much.
   pub writeback: Option<(Reg, isize)>,
   /// Every general-purpose register the instruction writes, a bit per
   /// [`Reg`], whatever `op` it lowered to. The stack pointer's moves are in
   /// `writeback` or `op` instead.
   pub writes:    u32,
   pub native:    Native,
}

#[derive(Clone, Copy, Debug)]
pub enum Native {
   #[cfg(desktop_locators)]
   X86(iced_x86::Mnemonic),
   Arm64(Insn),
   Thumb(u32),
}

/// Decodes `[start, end)` of `image`, which holds `isa` code.
pub fn decode(image: &Image<'_>, isa: Isa, start: usize, end: usize) -> Vec<Step> {
   decode_head(image, isa, start, end, usize::MAX)
}

/// Decodes at most `limit` instructions of `[start, end)`.
pub fn decode_head(image: &Image<'_>, isa: Isa, start: usize, end: usize, limit: usize) -> Vec<Step> {
   let mut steps = Vec::new();
   decode_into(image, isa, start, end, limit, true, &mut steps);
   steps
}

/// [`decode_head`] into `steps`, replacing what it held. x86 steps skip the
/// register writes, most of a decode's cost, unless `registers` is set.
///
/// Passes over every function reuse one buffer per thread, since Discord runs
/// with one malloc magazine and an allocation per function serializes cores.
#[cfg_attr(
   not(desktop_locators),
   expect(unused_variables, reason = "only the x86 decoder can skip register writes")
)]
pub(crate) fn decode_into(
   image: &Image<'_>,
   isa: Isa,
   start: usize,
   end: usize,
   limit: usize,
   registers: bool,
   steps: &mut Vec<Step>,
) {
   steps.clear();
   let Some(code) = image.read(start, end.saturating_sub(start)) else {
      return;
   };
   match isa {
      #[cfg(desktop_locators)]
      Isa::X86_64 { .. } => x86(image, code, start, limit, registers, steps),
      Isa::Aarch64 => {
         aarch64(
            &code[..code.len().min(limit.saturating_mul(4))],
            start,
            steps,
         );
         // PE calls reach many callees through a linker thunk, so steps name
         // the thunk's target.
         if image.format == Format::Pe {
            for step in steps.iter_mut() {
               if let Op::Call(target) | Op::Jump(target) = &mut step.op
                  && let Some(behind) = arm64::thunk_target(image, *target)
               {
                  *target = behind;
               }
            }
         }
      },
      Isa::Thumb2 => crate::index::thumb::decode(image, code, start, steps),
   }
   steps.truncate(limit);
}

#[cfg(desktop_locators)]
fn x86_reg(register: Register) -> Option<Reg> {
   if matches!(register, Register::AH | Register::BH | Register::CH | Register::DH) {
      return None;
   }

   gpr(register)
}

#[cfg(desktop_locators)]
fn x86_rhs(insn: &Instruction) -> Option<Value> {
   if insn.op1_kind() == OpKind::Register {
      x86_reg(insn.op1_register()).map(Value::Reg)
   } else {
      insn.try_immediate(1).ok().map(Value::Imm)
   }
}

#[cfg(desktop_locators)]
fn x86_logic(insn: &Instruction, op: LogicOp) -> Option<Op> {
   if insn.op0_kind() != OpKind::Register {
      return None;
   }

   let dst = x86_reg(insn.op0_register())?;
   let size = u8::try_from(insn.op0_register().size()).ok()?;

   if insn.op1_kind() == OpKind::Memory {
      if insn.memory_index() != Register::None || !insn.memory_base().is_gpr64() {
         return None;
      }

      return Some(Op::LogicMem {
         op,
         dst,
         base: x86_reg(insn.memory_base())?,
         offset: isize::try_from(insn.memory_displacement64().cast_signed()).ok()?,
         size,
      });
   }

   Some(Op::Logic { op, dst, lhs: dst, src: x86_rhs(insn)?, size })
}

#[cfg(desktop_locators)]
fn x86_conditional(insn: &Instruction) -> Option<Op> {
   let dst = x86_reg(insn.op0_register())?;
   let size = u8::try_from(insn.op0_register().size()).ok()?;
   let cond = Cond::x86(insn.condition_code());

   if insn.op_count() == 1 && size == 1 {
      return Some(Op::SetCond { dst, cond, size });
   }

   if insn.op_count() != 2 || insn.op1_kind() != OpKind::Register {
      return None;
   }

   Some(Op::Select {
      dst,
      cond,
      if_true: x86_reg(insn.op1_register())?,
      if_false: dst,
      increment: false,
      size,
   })
}

#[cfg(desktop_locators)]
fn gpr(register: Register) -> Option<Reg> {
   let full = register.full_register();
   if !full.is_gpr64() {
      return None;
   }

   Reg::try_from(full.number()).ok()
}

#[cfg(desktop_locators)]
fn x86_mov(instruction: &Instruction, rip_target: Option<usize>) -> Op {
   let Ok(size) = u8::try_from(instruction.memory_size().size().min(8)) else {
      return Op::Other;
   };

   let base = gpr(instruction.memory_base());
   let Ok(offset) = isize::try_from(instruction.memory_displacement64().cast_signed()) else {
      return Op::Other;
   };

   match (instruction.op0_kind(), instruction.op1_kind()) {
      (OpKind::Register, OpKind::Memory) => {
         match (gpr(instruction.op0_register()), rip_target, base) {
            (_, Some(target), _) => {
               Op::Global {
                  target,
                  store: false,
               }
            },
            (Some(reg), None, Some(base)) => {
               let Some(index) = gpr(instruction.memory_index()) else {
                  return Op::Load { reg, base, offset, size };
               };

               let Ok(scale) = u8::try_from(instruction.memory_index_scale()) else {
                  return Op::Other;
               };

               Op::LoadIndexed { reg, base, index, scale, offset, size }
            },
            _ => Op::Other,
         }
      },
      (OpKind::Memory, kind) => {
         let value = match kind {
            OpKind::Register => gpr(instruction.op1_register()).map(Value::Reg),
            _ => Some(Value::Imm(instruction.immediate(1))),
         };
         match (rip_target, base, value) {
            (Some(target), ..) => {
               Op::Global {
                  target,
                  store: true,
               }
            },
            (None, Some(base), Some(value)) => {
               Op::Store {
                  value,
                  base,
                  offset,
                  size,
               }
            },
            _ => Op::Other,
         }
      },
      (OpKind::Register, OpKind::Register) => {
         match (
            gpr(instruction.op0_register()),
            gpr(instruction.op1_register()),
         ) {
            (Some(dst), Some(src)) => Op::Move { dst, src },
            _ => Op::Other,
         }
      },
      (OpKind::Register, _) => {
         gpr(instruction.op0_register()).map_or(Op::Other, |reg| {
            Op::Imm {
               reg,
               value: instruction.immediate(1),
            }
         })
      },
      _ => Op::Other,
   }
}

#[cfg(desktop_locators)]
fn x86_test(instruction: &Instruction) -> Op {
   let cmp = instruction.mnemonic() == Mnemonic::Cmp;
   if instruction.op0_kind() == OpKind::Register {
      let reg = instruction.op0_register();
      if cmp {
         return gpr(reg)
            .zip(instruction.try_immediate(1).ok())
            .map_or(Op::Other, |(reg, value)| Op::Cmp { reg, value });
      }

      let Ok(size) = u8::try_from(reg.size()) else {
         return Op::Other;
      };

      return x86_reg(reg).zip(x86_rhs(instruction)).map_or(Op::Other, |(lhs, rhs)| {
         Op::Test { lhs, rhs, size }
      });
   }

   if instruction.op0_kind() != OpKind::Memory || instruction.memory_index() != Register::None {
      return Op::Other;
   }

   let (Some(base), Ok(value)) = (gpr(instruction.memory_base()), instruction.try_immediate(1))
   else {
      return Op::Other;
   };

   let Ok(offset) = isize::try_from(instruction.memory_displacement64().cast_signed()) else {
      return Op::Other;
   };

   let Ok(size) = u8::try_from(instruction.memory_size().size().min(8)) else {
      return Op::Other;
   };

   if cmp {
      Op::CmpMem { base, offset, size, value }
   } else {
      Op::TestMem { base, offset, size, value }
   }
}

#[cfg(desktop_locators)]
fn x86_op(image: &Image<'_>, instruction: &Instruction, pushed: Option<u64>) -> Op {
   let addr = |value: u64| usize::try_from(value).ok();
   let displacement = isize::try_from(instruction.memory_displacement64().cast_signed()).ok();
   let rip_target = instruction
      .is_ip_rel_memory_operand()
      .then(|| addr(instruction.ip_rel_memory_address()))
      .flatten();
   // A call through the CFG dispatch slot goes to `rax`. A file's slot holds
   // a `jmp rax` in the image, a process with CFG on points it into ntdll.
   let callee = || {
      rip_target
         .filter(|&slot| image.guard_dispatch != Some(slot))
         .and_then(|slot| image.read_usize(slot))
   };
   let branch = addr(instruction.near_branch_target()).filter(|&target| target != 0);
   match (instruction.flow_control(), instruction.mnemonic()) {
      (FlowControl::Call | FlowControl::IndirectCall, _) => {
         branch
            .or_else(callee)
            .filter(|&callee| image.is_code(callee))
            .map_or(Op::Other, Op::Call)
      },
      (FlowControl::UnconditionalBranch, _) => branch.map_or(Op::Other, Op::Jump),
      (FlowControl::IndirectBranch, _) => {
         callee()
            .filter(|&callee| image.is_code(callee))
            .map_or(Op::Other, Op::Jump)
      },
      (FlowControl::ConditionalBranch, _) => branch.map_or(Op::Other, Op::Branch),
      (FlowControl::Return, _) => Op::Ret,
      (_, Mnemonic::Lea) => {
         let base = gpr(instruction.memory_base())
            .filter(|_| instruction.memory_index() == Register::None);
         match (gpr(instruction.op0_register()), rip_target, base, displacement) {
            (Some(reg), Some(target), _, _) => Op::Addr { reg, target },
            (Some(reg), None, Some(base), Some(offset)) => {
               Op::Offset {
                  reg,
                  base,
                  offset,
               }
            },
            _ => Op::Other,
         }
      },
      (_, Mnemonic::Add) if instruction.op0_kind() == OpKind::Register => {
         let Some(reg) = gpr(instruction.op0_register()).filter(|&reg| reg != 4) else {
            return Op::Other;
         };

         instruction.try_immediate(1).ok().and_then(|imm| isize::try_from(imm.cast_signed()).ok())
            .map_or(Op::Other, |offset| Op::Offset { reg, base: reg, offset })
      },
      (_, Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd) => {
         x86_mov(instruction, rip_target)
      },
      _ if instruction.has_lock_prefix() && instruction.memory_index() == Register::None => {
         gpr(instruction.memory_base()).zip(displacement).map_or(Op::Other, |(base, offset)| {
            Op::Atomic {
               base,
               offset,
            }
         })
      },
      (_, Mnemonic::Cmp | Mnemonic::Test) if rip_target.is_none() => x86_test(instruction),
      (FlowControl::Next, _)
         if instruction.op0_kind() == OpKind::Register
            && rip_target.is_none()
            && instruction.condition_code() != ConditionCode::None =>
      {
         x86_conditional(instruction).unwrap_or(Op::Other)
      },
      (_, Mnemonic::Xor)
         if instruction.op0_kind() == OpKind::Register
            && instruction.op1_kind() == OpKind::Register
            && instruction.op0_register() == instruction.op1_register() =>
      {
         gpr(instruction.op0_register()).map_or(Op::Other, |reg| Op::Imm { reg, value: 0 })
      },
      (_, Mnemonic::And) if rip_target.is_none() => {
         x86_logic(instruction, LogicOp::And).unwrap_or(Op::Other)
      },
      (_, Mnemonic::Or) if rip_target.is_none() => {
         x86_logic(instruction, LogicOp::Or).unwrap_or(Op::Other)
      },
      (_, Mnemonic::Xor) if rip_target.is_none() => {
         x86_logic(instruction, LogicOp::Xor).unwrap_or(Op::Other)
      },
      (_, Mnemonic::Pop) if instruction.op0_kind() == OpKind::Register => {
         match (gpr(instruction.op0_register()), pushed) {
            (Some(reg), Some(value)) => Op::Imm { reg, value },
            _ => Op::Other,
         }
      },
      _ => {
         rip_target.map_or(Op::Other, |target| {
            Op::Global {
               target,
               store: false,
            }
         })
      },
   }
}

#[cfg(desktop_locators)]
fn x86_frame(
   instruction: &Instruction,
   frame: Option<(isize, Option<isize>)>,
   writeback: Option<(Reg, isize)>,
   op: Op,
   opens: bool,
) -> (Op, Option<(isize, Option<isize>)>) {
   const SP: Reg = 4;
   const RBP: Reg = 5;
   let lowered = op;
   let op = frame.map_or(op, |(depth, _)| op.rebased(RBP, SP, depth));
   let next = match (opens, frame) {
      (true, _) => Some((0, None)),
      (false, None) => None,
      (false, Some((depth, body))) => {
         // A frame over a page probes it between two `sub rsp`s.
         let body = match (instruction.mnemonic(), writeback) {
            (Mnemonic::Sub, Some((SP, by))) => Some(depth - by),
            (Mnemonic::Push, _) => body,
            _ => body.or(Some(depth)),
         };
         let depth = match (writeback, lowered) {
            (Some((SP, by)), _) => Some(depth - by),
            (
               _,
               Op::Offset {
                  reg: SP,
                  base: RBP,
                  offset,
               },
            ) => Some(-offset),
            (_, Op::Move { dst: SP, src: RBP }) => Some(0),
            _ if instruction.op0_kind() == OpKind::Register
               && instruction.op0_register() == Register::RSP =>
            {
               None
            },
            _ => Some(depth),
         };
         match (op, depth) {
            (Op::Ret | Op::Jump(_), Some(depth)) => Some((body.unwrap_or(depth), body)),
            (_, depth) => depth.map(|depth| (depth, body)),
         }
      },
   };
   (op, next)
}

#[cfg(desktop_locators)]
fn x86_writes(info: &mut InstructionInfoFactory, instruction: &Instruction) -> u32 {
   const SP: Reg = 4;
   info
      .info_options(instruction, InstructionInfoOptions::NO_MEMORY_USAGE)
      .used_registers()
      .iter()
      .filter(|used| {
         matches!(
            used.access(),
            OpAccess::Write
               | OpAccess::CondWrite
               | OpAccess::ReadWrite
               | OpAccess::ReadCondWrite
         )
      })
      .filter_map(|used| gpr(used.register()))
      .filter(|&reg| reg != SP)
      .fold(0, |writes, reg| writes | 1 << reg)
}

#[cfg(desktop_locators)]
fn x86(
   image: &Image<'_>,
   code: &[u8],
   ip: usize,
   limit: usize,
   registers: bool,
   steps: &mut Vec<Step>,
) {
   use iced_x86::{
      Decoder,
      DecoderOptions,
   };

   const SP: Reg = 4;
   const RBP: Reg = 5;

   let mut decoder = Decoder::with_ip(64, code, ip as u64, DecoderOptions::NONE);
   let mut instruction = Instruction::default();
   let mut info = InstructionInfoFactory::new();
   // x86 instructions average about four bytes.
   steps.reserve(limit.min(code.len() / 4 + 1));
   // The immediate the previous instruction pushed: `push 1; pop rsi` is how
   // ELF builds load small constants.
   let mut pushed = None;
   // The frame size a Win64 prologue over a page loads for `__chkstk`, `mov
   // eax, size; call __chkstk; sub rsp, rax`.
   let mut probe = None;
   // macOS keeps `push rbp; mov rbp, rsp` frames and addresses locals off
   // `rbp`, which Linux and Windows address off `rsp`. While the frame holds,
   // `(rbp - rsp, rbp - rsp once the prologue ends)` turns each `rbp` access
   // into the `rsp` one the other builds lower to.
   let mut frame = None::<(isize, Option<isize>)>;
   while steps.len() < limit && decoder.can_decode() {
      decoder.decode_out(&mut instruction);
      if instruction.is_invalid() {
         break;
      }
      let at = usize::try_from(instruction.ip()).unwrap_or(0);
      let op = x86_op(image, &instruction, pushed);
      let writes = if registers { x86_writes(&mut info, &instruction) } else { 0 };
      let moves_sp = instruction.op_count() == 2
         && instruction.op0_register() == Register::RSP
         && !matches!(instruction.op1_kind(), OpKind::Register | OpKind::Memory);
      let adjustment = || isize::try_from(instruction.immediate(1).cast_signed()).ok();
      let writeback = match instruction.mnemonic() {
         Mnemonic::Push => Some((SP, -8)),
         Mnemonic::Pop => Some((SP, 8)),
         Mnemonic::Sub if moves_sp => {
            adjustment().and_then(isize::checked_neg).map(|by| (SP, by))
         },
         Mnemonic::Add if moves_sp => adjustment().map(|by| (SP, by)),
         Mnemonic::Sub
            if instruction.op0_register() == Register::RSP
               && instruction.op1_register() == Register::RAX =>
         {
            probe.map(|size: isize| (SP, -size))
         },
         _ => None,
      };
      if instruction.op0_kind() == OpKind::Register
         && matches!(instruction.op0_register(), Register::EAX | Register::RAX)
      {
         probe = match op {
            Op::Imm { value, .. } if instruction.mnemonic() == Mnemonic::Mov => {
               isize::try_from(value.cast_signed()).ok()
            },
            _ => None,
         };
      }
      pushed = (instruction.mnemonic() == Mnemonic::Push
         && matches!(
            instruction.op0_kind(),
            OpKind::Immediate8to64 | OpKind::Immediate32to64
         ))
      .then(|| instruction.immediate(0));
      let opens = op == (Op::Move { dst: RBP, src: SP })
         && steps.len() == 1
         && image.read(steps[0].at, 1) == Some(&[0x55][..]);
      let (rebased, next) = x86_frame(&instruction, frame, writeback, op, opens);
      frame = next;
      let Ok(len) = u8::try_from(instruction.len()) else {
         break;
      };

      steps.push(Step {
         at,
         len,
         op: rebased,
         writeback,
         writes,
         native: Native::X86(instruction.mnemonic()),
      });
   }
}

#[allow(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   clippy::cast_sign_loss,
   reason = "one arm per instruction form, each value bounded by the encoding before the cast"
)]
fn arm64_op(
   insn: Insn,
   word: u32,
   index: usize,
   pages: &mut [(usize, usize); 32],
   held: &[Option<u64>; 32],
) -> (Op, Option<(Reg, isize)>) {
   let page = |rn: Reg| {
      let (set, page) = pages[usize::from(rn)];
      (set != usize::MAX && index - set <= PAIR_REACH).then_some(page)
   };
   let mut writeback = None;
   let decoded = match insn {
      Insn::Adrp { rd, page } => {
         pages[usize::from(rd)] = (index, page);
         Op::Addr { reg: rd, target: page }
      },
      Insn::Adr { rd, target } => Op::Addr { reg: rd, target },
      Insn::AddImm { rd, rn, imm } => {
         match page(rn) {
            Some(base) => Op::Addr { reg: rd, target: base.wrapping_add(imm) },
            None if imm == 0 => Op::Move { dst: rd, src: rn },
            None => Op::Offset { reg: rd, base: rn, offset: imm.cast_signed() },
         }
      },
      // `ldr xzr, [sp]`, a stack probe after macOS's outlined `sub sp, sp,
      // #0x1000`, loads into the zero register and leaves `sp` alone.
      Insn::Load { rt: 31, .. }
      | Insn::CmpReg { .. }
      | Insn::Bic { .. }
      | Insn::Br { .. }
      | Insn::Blr { .. } => Op::Other,
      Insn::Load { rt, rn, offset, size } | Insn::Store { rt, rn, offset, size } => {
         arm64_access(page(rn), matches!(insn, Insn::Store { .. }), rt, rn, offset, size as u8)
      },
      Insn::MovZ { rd, imm, .. } => Op::Imm { reg: rd, value: imm },
      Insn::MovK { rd, imm, shift, .. } => {
         held[usize::from(rd)].map_or(Op::Other, |value| {
            Op::Imm {
               reg:   rd,
               value: value & !(0xFFFF << shift) | u64::from(imm) << shift,
            }
         })
      },
      Insn::MovN { rd, imm, wide } => {
         Op::Imm {
            reg:   rd,
            value: if wide { !imm } else { u64::from(!(imm as u32)) },
         }
      },
      Insn::MovReg { rd, rm: 31, .. } => Op::Imm { reg: rd, value: 0 },
      Insn::MovReg { rd, rm, .. } => Op::Move { dst: rd, src: rm },
      Insn::CmpImm { rn, imm, .. } => Op::Cmp { reg: rn, value: imm as u64 },
      // The value compared with, as wide as the register.
      Insn::CmnImm { rn, imm, wide } => {
         Op::Cmp {
            reg:   rn,
            value: if wide {
               (imm as u64).wrapping_neg()
            } else {
               u64::from((imm as u32).wrapping_neg())
            },
         }
      },
      Insn::Bl { target } => Op::Call(target),
      Insn::B { target } => Op::Jump(target),
      Insn::BCond { target, .. } | Insn::Cbz { target, .. } | Insn::Tbz { target, .. } => {
         Op::Branch(target)
      },
      Insn::Ret => Op::Ret,
      Insn::LdAdd { rn, .. } => Op::Atomic { base: rn, offset: 0 },
      // Load/store exclusive, CAS and the LSE read-modify-writes.
      Insn::Other(word)
         if word & 0x3F00_0000 == 0x0800_0000 || word & 0x3F20_0C00 == 0x3820_0000 =>
      {
         Op::Atomic {
            base:   ((word >> 5) & 0x1F) as Reg,
            offset: 0,
         }
      },
      // Windows' frames over a page: `mov x15, size / 16; bl __chkstk;
      // sub sp, sp, x15, uxtx #4`.
      Insn::Other(0xCB2F_73FF) if held[15].is_some() => {
         writeback = held[15]
            .and_then(|units| isize::try_from(units).ok())
            .and_then(|units| units.checked_mul(-16))
            .map(|by| (31, by));
         Op::Other
      },
      Insn::Other(_) | Insn::Cset { .. } | Insn::Csinc { .. }
      | Insn::LoadReg { .. } | Insn::Writeback { .. } => return arm64_other(word),
   };

   (decoded, writeback)
}

const fn arm64_access(
   page: Option<usize>,
   store: bool,
   reg: Reg,
   base: Reg,
   offset: usize,
   size: u8,
) -> Op {
   if let Some(addr) = page {
      return Op::Global { target: addr.wrapping_add(offset), store };
   }

   if store {
      Op::Store { value: Value::Reg(reg), base, offset: offset.cast_signed(), size }
   } else {
      Op::Load { reg, base, offset: offset.cast_signed(), size }
   }
}

fn aarch64(code: &[u8], pc: usize, steps: &mut Vec<Step>) {
   // The last `adrp` each register got, by step index, and its page.
   let mut pages = [(usize::MAX, 0usize); 32];
   // The constant each register holds since its last write, for the `movk`s
   // building a wider one on top of a `mov`.
   let mut held = [None::<u64>; 32];
   steps.reserve(code.len() / 4);
   let words = code.as_chunks::<4>().0;
   for (index, (at, insn)) in arm64::decode_all(code, pc).enumerate() {
      let Some(&bytes) = words.get(index) else {
         break;
      };

      let word = u32::from_le_bytes(bytes);
      let (decoded, writeback) = arm64_op(insn, word, index, &mut pages, &held);
      let op = match decoded {
         Op::VecLoad {
            reg,
            base,
            offset,
            size,
         } => {
            let (set, page) = pages[usize::from(base)];
            if set != usize::MAX && index - set <= PAIR_REACH {
               Op::VecGlobal {
                  reg,
                  target: page.wrapping_add_signed(offset),
                  size,
               }
            } else {
               decoded
            }
         },
         Op::Other => {
            words
               .get(index)
               .and_then(|&word| vec_literal(u32::from_le_bytes(word), at))
               .unwrap_or(decoded)
         },
         _ => decoded,
      };
      let writes = arm64_writes(word);
      for (reg, value) in held.iter_mut().enumerate() {
         if writes & 1 << reg != 0 {
            *value = None;
         }
      }
      // A page another instruction overwrote is no base for later offsets.
      if !matches!(insn, Insn::Adrp { .. }) {
         for (reg, page) in pages.iter_mut().enumerate() {
            if writes & 1 << reg != 0 {
               *page = (usize::MAX, 0);
            }
         }
      }
      if let Op::Imm { reg, value } = op
         && let Some(slot) = held.get_mut(usize::from(reg))
      {
         *slot = Some(value);
      }
      steps.push(Step {
         at,
         len: 4,
         op,
         writeback,
         writes,
         native: Native::Arm64(insn),
      });
   }
}

/// The general-purpose registers an arm64 instruction writes, `x31` aside
/// since it is `sp` or the zero register. Loads into SIMD registers and FP
/// data processing write none, conversions to an integer register aside.
const fn arm64_writes(word: u32) -> u32 {
   const fn bit(reg: u32) -> u32 {
      if reg == 31 { 0 } else { 1 << reg }
   }
   let rd = bit(word & 0x1F);
   let rt2 = bit((word >> 10) & 0x1F);
   let rs = bit((word >> 16) & 0x1F);
   let load = word & 0x40_0000 != 0;
   match (word >> 25) & 0xF {
      // Data processing, immediate and register.
      0b1000 | 0b1001 | 0b0101 | 0b1101 => rd,
      // `mrs`, and `bl`/`blr`'s link register.
      0b1010 | 0b1011 => {
         if word & 0xFFF0_0000 == 0xD530_0000 {
            rd
         } else if word & 0xFC00_0000 == 0x9400_0000 || word & 0xFFFF_FC1F == 0xD63F_0000 {
            bit(30)
         } else {
            0
         }
      },
      // Loads and stores, the vector ones writing no general register.
      class if class & 0b0101 == 0b0100 => {
         if word & 0x0400_0000 != 0 {
            0
         } else if word & 0x3B00_0000 == 0x1800_0000 {
            if word >> 30 == 3 { 0 } else { rd }
         } else if word & 0x3A00_0000 == 0x2800_0000 {
            if load { rd | rt2 } else { 0 }
         } else if word & 0x3F00_0000 == 0x0800_0000 {
            // Exclusives and compare-and-swaps write their status or old value.
            rd | rs | if load { rt2 } else { 0 }
         } else if word & 0xC0_0000 == 0 && word & 0x20_0C00 != 0x20_0000 {
            0
         } else {
            rd
         }
      },
      // Conversions from a floating-point register to an integer one.
      _ if word & 0x5F20_FC00 == 0x1E20_0000 && matches!((word >> 16) & 7, 0 | 1 | 4 | 5 | 6) => rd,
      _ => 0,
   }
}

/// The bytes a SIMD and FP access of size field `size` and opcode `opc`
/// moves, where the 128-bit form reuses `size` 0.
const fn vec_size(size: u32, opc: u32) -> Option<u8> {
   match (size, opc & 2) {
      (0, 2) => Some(16),
      (_, 0) => Some(1 << size),
      _ => None,
   }
}

/// `ldr s/d/q, label`, a SIMD and FP load from a literal next to the code.
#[allow(
   clippy::cast_possible_truncation,
   reason = "the register field is masked to 5 bits before the cast"
)]
const fn vec_literal(word: u32, at: usize) -> Option<Op> {
   let opc = word >> 30;
   if word & 0x3F00_0000 != 0x1C00_0000 || opc == 3 {
      return None;
   }
   let imm = (((word >> 5) & 0x7_FFFF) << 13).cast_signed() >> 11;
   Some(Op::VecGlobal {
      reg:    (word & 0x1F) as Reg,
      target: at.wrapping_add_signed(imm as isize),
      size:   4 << opc,
   })
}

/// The SIMD and FP loads and stores that move no base register: `ldp`/`stp`
/// at a signed offset, `ldur`/`stur`, and `ldr`/`str` at an unsigned scaled
/// offset.
#[allow(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "each field is masked to its encoded width before the cast"
)]
fn arm64_vec(word: u32) -> Option<Op> {
   let rt = (word & 0x1F) as Reg;
   let base = ((word >> 5) & 0x1F) as Reg;
   let signed =
      |value: u32, bits: u32| ((value << (32 - bits)).cast_signed() >> (32 - bits)) as isize;
   let (opc, load) = (word >> 30, word & (1 << 22) != 0);
   if word & 0x3E00_0000 == 0x2C00_0000 && (word >> 23) & 7 == 2 && opc != 3 {
      let size = 4u8 << opc;
      let offset = signed((word >> 15) & 0x7F, 7) * isize::from(size);
      let regs = [rt, ((word >> 10) & 0x1F) as Reg];
      return Some(if load {
         Op::VecLoadPair {
            regs,
            base,
            offset,
            size,
         }
      } else {
         Op::VecStorePair {
            values: regs,
            base,
            offset,
            size,
         }
      });
   }
   let unscaled = word & 0x3F20_0C00 == 0x3C00_0000;
   if !unscaled && word & 0x3F00_0000 != 0x3D00_0000 {
      return None;
   }
   let opc = (word >> 22) & 3;
   let size = vec_size(word >> 30, opc)?;
   let offset = if unscaled {
      signed((word >> 12) & 0x1FF, 9)
   } else {
      ((word >> 10) & 0xFFF) as isize * isize::from(size)
   };
   Some(if opc & 1 == 1 {
      Op::VecLoad {
         reg: rt,
         base,
         offset,
         size,
      }
   } else {
      Op::VecStore {
         value: rt,
         base,
         offset,
         size,
      }
   })
}

const fn logical_immediate(word: u32, size: u8) -> Option<u64> {
   let imms = (word >> 10) & 63;
   let rotation = (word >> 16) & 63;
   let length = ((word >> 16) & 64) | (!imms & 63);
   if length < 2 || (size == 4 && length >= 64) {
      return None;
   }

   let mut width = 1 << length.ilog2();
   let ones = (imms & (width - 1)) + 1;
   if ones == width {
      return None;
   }

   let mut bits = (1_u64 << ones) - 1;
   while width < 64 {
      bits |= bits << width;
      width *= 2;
   }

   let mask = bits.rotate_right(rotation);
   Some(if size == 4 { mask & 0xFFFF_FFFF } else { mask })
}

fn arm64_logic(word: u32, dst: Reg, lhs: Reg, rhs: Reg) -> Option<Op> {
   let size = if word >> 31 == 0 { 4 } else { 8 };
   if word & 0x7FE0_0800 == 0x1A80_0000 {
      return Some(Op::Select {
         dst,
         cond: Cond::arm64(word.to_le_bytes()[1] >> 4),
         if_true: lhs,
         if_false: rhs,
         increment: word & (1 << 10) != 0,
         size,
      });
   }

   let src = if word & 0x1FE0_FC00 == 0x0A00_0000 {
      Value::Reg(rhs)
   } else if word & 0x1F80_0000 == 0x1200_0000 {
      Value::Imm(logical_immediate(word, size)?)
   } else {
      return None;
   };

   let op = match (word & (1 << 30) != 0, word & (1 << 29) != 0) {
      (false, false) => LogicOp::And,
      (false, true) => LogicOp::Or,
      (true, false) => LogicOp::Xor,
      (true, true) => return (dst == 31).then_some(Op::Test { lhs, rhs: src, size }),
   };

   Some(Op::Logic { op, dst, lhs, src, size })
}

/// The forms [`arm64::decode`] leaves as [`Insn::Other`] that track stack and
/// field values: general register pairs, unscaled and indexed single loads and
/// stores, register-offset loads, and `sub` of an immediate. Each comes with
/// the base register an indexed form moves.
#[allow(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "each field is masked to its encoded width before the cast"
)]
fn arm64_other(word: u32) -> (Op, Option<(Reg, isize)>) {
   let rt = (word & 0x1F) as Reg;
   let rn = ((word >> 5) & 0x1F) as Reg;
   let signed =
      |value: u32, bits: u32| ((value << (32 - bits)).cast_signed() >> (32 - bits)) as isize;
   let rm = ((word >> 16) & 0x1F) as Reg;
   if let Some(op) = arm64_logic(word, rt, rn, rm) {
      return (op, None);
   }
   if let Some(op) = arm64_vec(word) {
      return (op, None);
   }
   // `ldp`/`stp`/`ldpsw`: opc 101 V mode L imm7 Rt2 Rn Rt, mode 1 post, 2
   // offset, 3 pre. Indexed SIMD pairs only matter for moving `sp`.
   let (mode, opc, load) = ((word >> 23) & 7, word >> 30, word & (1 << 22) != 0);
   if word & 0x3E00_0000 == 0x2C00_0000 && matches!(mode, 1 | 3) {
      let imm = signed((word >> 15) & 0x7F, 7) * (4 << opc);
      return (Op::Other, Some((rn, imm)));
   }
   if word & 0x3E00_0000 == 0x2800_0000
      && matches!(mode, 1..=3)
      && (opc == 0 || opc == 2 || (opc == 1 && load))
   {
      let size: u8 = if opc == 2 { 8 } else { 4 };
      let imm = signed((word >> 15) & 0x7F, 7) * isize::from(size);
      let regs = [rt, ((word >> 10) & 0x1F) as Reg];
      let offset = if mode == 1 { 0 } else { imm };
      let op = if load {
         Op::LoadPair {
            regs,
            base: rn,
            offset,
            size,
         }
      } else {
         Op::StorePair {
            values: regs,
            base: rn,
            offset,
            size,
         }
      };
      return (op, (mode != 2).then_some((rn, imm)));
   }
   // `ldur`/`stur` and the indexed `ldr`/`str`: size 111 0 00 opc 0 imm9 mode
   // Rn Rt, mode 0 unscaled, 1 post, 3 pre.
   let (mode, opc, scale) = ((word >> 10) & 3, (word >> 22) & 3, word >> 30);
   let prefetch = (scale == 3 && opc >= 2) || (scale == 2 && opc == 3);
   if word & 0x3F20_0000 == 0x3C00_0000 && matches!(mode, 1 | 3) {
      return (Op::Other, Some((rn, signed((word >> 12) & 0x1FF, 9))));
   }
   if word & 0x3F20_0000 == 0x3800_0000 && mode != 2 && !prefetch {
      let size = 1u8 << scale;
      let imm = signed((word >> 12) & 0x1FF, 9);
      let offset = if mode == 1 { 0 } else { imm };
      let op = if opc == 0 {
         Op::Store {
            value: Value::Reg(rt),
            base: rn,
            offset,
            size,
         }
      } else {
         Op::Load {
            reg: rt,
            base: rn,
            offset,
            size,
         }
      };
      return (op, (mode != 0).then_some((rn, imm)));
   }
   // `ldr rt, [rn, rm{, extend {#amount}}]`: size 111 0 00 opc 1 Rm option S
   // 10 Rn Rt, S scaling the index by the access size.
   if word & 0x3F20_0C00 == 0x3820_0800 && opc != 0 && !prefetch {
      let size = 1u8 << scale;
      let op = Op::LoadIndexed {
         reg: rt,
         base: rn,
         index: ((word >> 16) & 0x1F) as Reg,
         scale: if word & 0x1000 != 0 { size } else { 1 },
         offset: 0,
         size,
      };
      return (op, None);
   }
   // `sub rd, rn, #imm{, lsl #12}`.
   if word & 0x7F80_0000 == 0x5100_0000 {
      let imm = (((word >> 10) & 0xFFF) as isize) << if word & (1 << 22) != 0 { 12 } else { 0 };
      return (
         Op::Offset {
            reg:    rt,
            base:   rn,
            offset: -imm,
         },
         None,
      );
   }
   (Op::Other, None)
}

/// How far after an `adrp` its `add` or `ldr` is looked for, as in
/// [`arm64::code_refs`].
pub const PAIR_REACH: usize = 12;
