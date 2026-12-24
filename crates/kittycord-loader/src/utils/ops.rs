use iced_x86::{
    Code, ConditionCode, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess,
    OpKind, Register,
};

pub use crate::utils::arm64::Addressing;
use crate::utils::arm64::{self, Ins};
use crate::utils::image::Image;

/// A register of either ISA: 0 to 30 are general registers (x86 in iced order, rsp excluded), 31 is the
/// stack pointer, 32 to 63 vector registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Reg(pub u8);

impl Reg {
    pub const SP: Reg = Reg(31);
    /// The arm64 zero register, always reads as 0.
    pub const ZERO: Reg = Reg(64);
    pub const COUNT: usize = 65;

    pub fn bit(self) -> u64 {
        if self.0 < 64 { 1 << self.0 } else { 0 }
    }
}

/// A memory operand. Without a base, `offset` is the absolute address. With pre-indexing the access is at
/// `base + offset` and the base becomes that address, with post-indexing it is at `base` and the base moves by
/// `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mem {
    pub base: Option<Reg>,
    pub offset: i64,
    pub mode: Addressing,
}

impl Mem {
    #[cfg(test)]
    pub fn at(base: Reg, offset: i64) -> Mem {
        Mem {
            base: Some(base),
            offset,
            mode: Addressing::Offset,
        }
    }

    pub fn accessed(self) -> i64 {
        match self.mode {
            Addressing::PostIndex => 0,
            Addressing::Offset | Addressing::PreIndex => self.offset,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    Reg(Reg),
    Imm(i64),
    Mem(Mem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Direct(usize),
    /// Through the pointer stored at this image address.
    Slot(usize),
    Register(Reg),
    Memory(Mem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Call(Target),
    Jump(Target),
    Branch(usize),
    Return,
    Trap,
    /// `pair` is loaded from the next `size` bytes.
    Load {
        dst: Reg,
        pair: Option<Reg>,
        mem: Mem,
        size: u8,
    },
    Store {
        src: Operand,
        pair: Option<Reg>,
        mem: Mem,
        size: u8,
    },
    Address {
        dst: Reg,
        target: usize,
    },
    /// The 4 KiB page of an address, completed by a later add or load offset.
    Page {
        dst: Reg,
        page: usize,
    },
    Add {
        dst: Reg,
        src: Reg,
        imm: i64,
    },
    /// `dst = src - (amount << shift)`, as a frame too large for an immediate is reserved.
    Sub {
        dst: Reg,
        src: Reg,
        amount: Reg,
        shift: u8,
    },
    Move {
        dst: Reg,
        src: Reg,
    },
    /// For a vector register `value` is its low 64 bits.
    Immediate {
        dst: Reg,
        value: u64,
    },
    Compare {
        lhs: Operand,
        rhs: Operand,
    },
    /// `dst = src * by + plus`, `size` bytes wide. An arm64 `umaddl`, `smaddl`, `umull` or `smull` multiplies 32-bit
    /// `src` and `by` into 8 bytes. Their values are taken as held, so a negative `smaddl` source is not sign-extended.
    /// `src` is memory only in an x86 `imul` of memory by an immediate.
    Multiply {
        dst: Reg,
        src: Operand,
        by: Operand,
        plus: Option<Reg>,
        size: u8,
    },
    /// `dst = src << by`, `size` bytes wide.
    ShiftLeft {
        dst: Reg,
        src: Reg,
        by: u8,
        size: u8,
    },
    /// `dst = src << by`, the count read from a register and taken modulo the width: x86 `shl` by `cl`, arm64 `lsl`
    /// by a register.
    ShiftLeftBy {
        dst: Reg,
        src: Reg,
        by: Reg,
        size: u8,
    },
    /// `dst = base + (index << shift) + offset`: an x86 `lea` with an index or an add of two registers, an
    /// arm64 add of a shifted register.
    Index {
        dst: Reg,
        base: Option<Reg>,
        index: Reg,
        shift: u8,
        offset: i64,
    },
    /// `dst = src & imm`, `size` bytes wide: an x86 `and` of a register with an immediate, an arm64 `and` or `ands`
    /// with a bitmask immediate. An arm64 `tst` is an `ands` into the zero register, an x86 `test` is a `Compare`.
    And {
        dst: Reg,
        src: Reg,
        imm: u64,
        size: u8,
    },
    /// `dst = yes` when `Insn::condition` holds, else `no`.
    Select {
        dst: Reg,
        yes: Operand,
        no: Operand,
    },
    /// arm64 `movk`: `dst` keeps its other bits and takes `value` at bit `shift`, `size` bytes wide.
    Insert {
        dst: Reg,
        value: u16,
        shift: u8,
        size: u8,
    },
    /// x86 `rep movs`: copies `count` elements of `size` bytes from where `src` points to where `dst` points.
    Copy {
        dst: Reg,
        src: Reg,
        count: Reg,
        size: u8,
    },
    /// A load of `size` bytes from `base + (index << shift) + offset`, as a jump table is read. `signed` when it
    /// is sign-extended.
    LoadIndexed {
        dst: Reg,
        base: Option<Reg>,
        index: Reg,
        shift: u8,
        offset: i64,
        size: u8,
        signed: bool,
    },
    Other,
}

/// A condition on the flags, named for what it means after a compare of `lhs` with `rhs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    Equal,
    NotEqual,
    /// Unsigned `lhs < rhs`.
    Below,
    AboveOrEqual,
    BelowOrEqual,
    Above,
    /// Signed `lhs < rhs`.
    Less,
    GreaterOrEqual,
    LessOrEqual,
    Greater,
    Negative,
    NotNegative,
    Overflow,
    NoOverflow,
    /// x86, and unordered after a float compare.
    Parity,
    NoParity,
    Always,
}

/// What an instruction sets the flags from: `lhs - rhs`, or `lhs & rhs` with `and`, `size` bytes wide. A test of
/// a register with itself is a compare with 0. An arm64 add of an immediate is a compare with its negation, which
/// holds for equality only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compared<T = Operand> {
    pub lhs: T,
    pub rhs: T,
    pub and: bool,
    pub size: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flags {
    Kept,
    Compared(Compared),
    /// From a float compare of `lhs` with `rhs`: x86 `ucomiss` and friends, arm64 `fcmp`.
    Float(Compared),
    /// From a compare made only when the condition holds on the flags before it, else set to a constant: arm64
    /// `ccmp`, and `ccmn` with an immediate.
    Conditional(Compared, Cond),
    /// Set some other way, or left undefined.
    Changed,
}

/// When a conditional branch or select takes its first way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// On the flags the last instruction that set them left.
    Flags(Cond),
    /// On a compare of its own: arm64 `cbz` and `cbnz` against 0, `tbz` and `tbnz` of one bit.
    Compared(Compared, Cond),
}

/// One decoded instruction. `writes` has a bit for every register it may change, its `op` included, `reads` for
/// every register it may read. `mem` is the memory it addresses, also when `op` is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insn {
    pub at: usize,
    pub len: usize,
    pub op: Op,
    pub writes: u64,
    pub reads: u64,
    pub mem: Option<Mem>,
    pub flags: Flags,
    pub condition: Option<Condition>,
}

impl Insn {
    pub fn next(&self) -> usize {
        self.at + self.len
    }
}

pub fn code(image: &Image, start: usize, end: usize) -> Vec<Insn> {
    let Some(bytes) = end.checked_sub(start).and_then(|len| image.read(start, len)) else {
        return Vec::new();
    };
    if image.arm64 {
        arm64_code(bytes, start)
    } else {
        x86_code(bytes, start)
    }
}

pub fn x86_code(bytes: &[u8], start: usize) -> Vec<Insn> {
    let mut info = InstructionInfoFactory::new();
    Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
        .into_iter()
        .map(|ins| {
            let op = x86_op(&ins);
            let used = info.info(&ins).used_registers();
            let mask = |accesses: &[OpAccess]| {
                used.iter()
                    .filter(|used| accesses.contains(&used.access()))
                    .filter_map(|used| x86_reg(used.register()))
                    .fold(0, |mask, reg| mask | reg.bit())
            };
            let (flags, condition) = x86_flags(&ins);
            let writes = match op {
                Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap => 0,
                _ => mask(&[
                    OpAccess::Write,
                    OpAccess::CondWrite,
                    OpAccess::ReadWrite,
                    OpAccess::ReadCondWrite,
                ]),
            };
            let reads = match op {
                Op::Immediate { .. } => 0,
                _ => mask(&[
                    OpAccess::Read,
                    OpAccess::CondRead,
                    OpAccess::ReadWrite,
                    OpAccess::ReadCondWrite,
                ]),
            };
            let mem = match op {
                Op::Load { mem, .. } | Op::Store { mem, .. } => Some(mem),
                _ => (0..ins.op_count())
                    .any(|operand| ins.op_kind(operand) == OpKind::Memory)
                    .then(|| x86_mem(&ins))
                    .flatten(),
            };
            Insn {
                at: ins.ip() as usize,
                len: ins.len(),
                op,
                writes,
                reads,
                mem,
                flags,
                condition: condition.filter(|_| matches!(op, Op::Branch(_) | Op::Select { .. })),
            }
        })
        .collect()
}

fn x86_flags(ins: &Instruction) -> (Flags, Option<Condition>) {
    let condition = match ins.condition_code() {
        ConditionCode::None => None,
        ConditionCode::o => Some(Cond::Overflow),
        ConditionCode::no => Some(Cond::NoOverflow),
        ConditionCode::b => Some(Cond::Below),
        ConditionCode::ae => Some(Cond::AboveOrEqual),
        ConditionCode::e => Some(Cond::Equal),
        ConditionCode::ne => Some(Cond::NotEqual),
        ConditionCode::be => Some(Cond::BelowOrEqual),
        ConditionCode::a => Some(Cond::Above),
        ConditionCode::s => Some(Cond::Negative),
        ConditionCode::ns => Some(Cond::NotNegative),
        ConditionCode::p => Some(Cond::Parity),
        ConditionCode::np => Some(Cond::NoParity),
        ConditionCode::l => Some(Cond::Less),
        ConditionCode::ge => Some(Cond::GreaterOrEqual),
        ConditionCode::le => Some(Cond::LessOrEqual),
        ConditionCode::g => Some(Cond::Greater),
    }
    .map(Condition::Flags);
    if ins.rflags_modified() == 0 && !matches!(ins.flow_control(), FlowControl::Call | FlowControl::IndirectCall) {
        return (Flags::Kept, condition);
    }
    if let (Mnemonic::Ucomiss | Mnemonic::Comiss | Mnemonic::Vucomiss | Mnemonic::Vcomiss, Some(lhs), Some(rhs))
    | (Mnemonic::Ucomisd | Mnemonic::Comisd | Mnemonic::Vucomisd | Mnemonic::Vcomisd, Some(lhs), Some(rhs)) =
        (ins.mnemonic(), x86_operand(ins, 0), x86_operand(ins, 1))
    {
        let size = match ins.mnemonic() {
            Mnemonic::Ucomiss | Mnemonic::Comiss | Mnemonic::Vucomiss | Mnemonic::Vcomiss => 4,
            _ => 8,
        };
        let compared = Compared {
            lhs,
            rhs,
            and: false,
            size,
        };
        return (Flags::Float(compared), condition);
    }
    let and = match ins.mnemonic() {
        Mnemonic::Cmp | Mnemonic::Sub => false,
        Mnemonic::Test | Mnemonic::And => true,
        _ => return (Flags::Changed, condition),
    };
    let high = (0..ins.op_count()).any(|operand| {
        ins.op_kind(operand) == OpKind::Register
            && matches!(
                ins.op_register(operand),
                Register::AH | Register::CH | Register::DH | Register::BH
            )
    });
    let size = match ins.op0_kind() {
        OpKind::Register => ins.op0_register().size(),
        _ => ins.memory_size().size(),
    } as u8;
    let (Some(lhs), Some(rhs), false) = (x86_operand(ins, 0), x86_operand(ins, 1), high) else {
        return (Flags::Changed, condition);
    };
    let compared = match (lhs, rhs) {
        (Operand::Reg(lhs), Operand::Reg(rhs)) if and && lhs == rhs && ins.op0_register() == ins.op1_register() => {
            Compared {
                lhs: Operand::Reg(lhs),
                rhs: Operand::Imm(0),
                and: false,
                size,
            }
        }
        _ => Compared { lhs, rhs, and, size },
    };
    (Flags::Compared(compared), condition)
}

pub fn x86_reg(register: Register) -> Option<Reg> {
    let full = register.full_register();
    if full == Register::RSP {
        return Some(Reg::SP);
    }
    if full.is_gpr64() {
        return Some(Reg((full as u32 - Register::RAX as u32) as u8));
    }
    full.is_zmm()
        .then(|| Reg(32 + (full as u32 - Register::ZMM0 as u32) as u8))
}

fn x86_mem(ins: &Instruction) -> Option<Mem> {
    if ins.is_ip_rel_memory_operand() {
        return Some(Mem {
            base: None,
            offset: ins.ip_rel_memory_address() as i64,
            mode: Addressing::Offset,
        });
    }
    if ins.memory_index() != Register::None || ins.segment_prefix() != Register::None {
        return None;
    }
    let base = match ins.memory_base() {
        Register::None => None,
        base => Some(x86_reg(base)?),
    };
    Some(Mem {
        base,
        offset: ins.memory_displacement64() as i64,
        mode: Addressing::Offset,
    })
}

fn x86_operand(ins: &Instruction, operand: u32) -> Option<Operand> {
    match ins.op_kind(operand) {
        OpKind::Register => x86_reg(ins.op_register(operand)).map(Operand::Reg),
        OpKind::Memory => x86_mem(ins).map(Operand::Mem),
        OpKind::Immediate8
        | OpKind::Immediate16
        | OpKind::Immediate32
        | OpKind::Immediate64
        | OpKind::Immediate8to16
        | OpKind::Immediate8to32
        | OpKind::Immediate8to64
        | OpKind::Immediate32to64 => Some(Operand::Imm(ins.immediate(operand) as i64)),
        _ => None,
    }
}

fn x86_target(ins: &Instruction) -> Option<Target> {
    match ins.op0_kind() {
        OpKind::NearBranch64 => Some(Target::Direct(ins.near_branch_target() as usize)),
        OpKind::Register => x86_reg(ins.op0_register()).map(Target::Register),
        OpKind::Memory => match x86_mem(ins)? {
            Mem { base: None, offset, .. } => Some(Target::Slot(offset as usize)),
            mem => Some(Target::Memory(mem)),
        },
        _ => None,
    }
}

fn x86_op(ins: &Instruction) -> Op {
    let (op0, op1) = (x86_operand(ins, 0), x86_operand(ins, 1));
    let wide = |reg: Option<Operand>| matches!(reg, Some(Operand::Reg(reg)) if reg.0 < 32);
    let size = ins.memory_size().size() as u8;
    match ins.flow_control() {
        FlowControl::Call | FlowControl::IndirectCall => {
            return x86_target(ins).map_or(Op::Other, Op::Call);
        }
        FlowControl::UnconditionalBranch | FlowControl::IndirectBranch => {
            return x86_target(ins).map_or(Op::Other, Op::Jump);
        }
        FlowControl::ConditionalBranch => return Op::Branch(ins.near_branch_target() as usize),
        FlowControl::Return => return Op::Return,
        FlowControl::Interrupt | FlowControl::Exception => return Op::Trap,
        _ => {}
    }
    let element = match ins.code() {
        Code::Movsb_m8_m8 => 1,
        Code::Movsw_m16_m16 => 2,
        Code::Movsd_m32_m32 => 4,
        Code::Movsq_m64_m64 => 8,
        _ => 0,
    };
    if element > 0 && ins.has_rep_prefix() {
        return Op::Copy {
            dst: Reg(7),
            src: Reg(6),
            count: Reg(1),
            size: element,
        };
    }
    if ins.condition_code() != ConditionCode::None {
        return match (op0, op1) {
            (Some(Operand::Reg(dst)), None) if ins.op0_register().is_gpr8() => Op::Select {
                dst,
                yes: Operand::Imm(1),
                no: Operand::Imm(0),
            },
            (Some(Operand::Reg(dst)), Some(yes)) if wide(op0) && ins.op_count() == 2 => Op::Select {
                dst,
                yes,
                no: Operand::Reg(dst),
            },
            _ => Op::Other,
        };
    }
    let width = ins.op0_register().size() as u8;
    let scalar = ins.op0_register().is_gpr32() || ins.op0_register().is_gpr64();
    match (ins.mnemonic(), op0, op1) {
        (
            Mnemonic::Mov
            | Mnemonic::Movzx
            | Mnemonic::Movsx
            | Mnemonic::Movsxd
            | Mnemonic::Movups
            | Mnemonic::Movaps
            | Mnemonic::Movdqu
            | Mnemonic::Movdqa
            | Mnemonic::Movq
            | Mnemonic::Movd
            | Mnemonic::Movsd
            | Mnemonic::Movss
            | Mnemonic::Vmovups
            | Mnemonic::Vmovaps
            | Mnemonic::Vmovdqu
            | Mnemonic::Vmovdqa,
            Some(Operand::Reg(dst)),
            Some(Operand::Mem(mem)),
        ) => Op::Load {
            dst,
            pair: None,
            mem,
            size,
        },
        (
            Mnemonic::Mov
            | Mnemonic::Movups
            | Mnemonic::Movaps
            | Mnemonic::Movdqu
            | Mnemonic::Movdqa
            | Mnemonic::Movq
            | Mnemonic::Movd
            | Mnemonic::Movsd
            | Mnemonic::Movss
            | Mnemonic::Vmovups
            | Mnemonic::Vmovaps
            | Mnemonic::Vmovdqu
            | Mnemonic::Vmovdqa,
            Some(Operand::Mem(mem)),
            Some(src @ (Operand::Reg(_) | Operand::Imm(_))),
        ) => Op::Store {
            src,
            pair: None,
            mem,
            size,
        },
        (Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd, Some(Operand::Reg(dst)), None)
            if scalar
                && ins.op1_kind() == OpKind::Memory
                && ins.segment_prefix() == Register::None
                && !ins.is_ip_rel_memory_operand() =>
        {
            x86_reg(ins.memory_index()).map_or(Op::Other, |index| Op::LoadIndexed {
                dst,
                base: x86_reg(ins.memory_base()),
                index,
                shift: ins.memory_index_scale().trailing_zeros() as u8,
                offset: ins.memory_displacement64() as i64,
                size,
                signed: matches!(ins.mnemonic(), Mnemonic::Movsx | Mnemonic::Movsxd),
            })
        }
        (Mnemonic::Mov, Some(Operand::Reg(dst)), Some(Operand::Reg(src)))
            if ins.op0_register().is_gpr64() && ins.op1_register().is_gpr64() =>
        {
            Op::Move { dst, src }
        }
        (Mnemonic::Mov, Some(Operand::Reg(dst)), Some(Operand::Imm(value))) if wide(op0) => Op::Immediate {
            dst,
            value: value as u64 & x86_width(ins.op0_register()),
        },
        (Mnemonic::Xor, Some(Operand::Reg(dst)), Some(Operand::Reg(src)))
            if dst == src && ins.op0_register() == ins.op1_register() && !ins.op0_register().is_gpr8() =>
        {
            Op::Immediate { dst, value: 0 }
        }
        (Mnemonic::Xorps | Mnemonic::Xorpd | Mnemonic::Pxor, Some(Operand::Reg(dst)), Some(Operand::Reg(src)))
            if dst == src && dst.0 >= 32 =>
        {
            Op::Immediate { dst, value: 0 }
        }
        (Mnemonic::Vxorps | Mnemonic::Vxorpd | Mnemonic::Vpxor, Some(Operand::Reg(dst)), Some(Operand::Reg(src)))
            if dst.0 >= 32 && x86_operand(ins, 2) == Some(Operand::Reg(src)) =>
        {
            Op::Immediate { dst, value: 0 }
        }
        (Mnemonic::Lea, Some(Operand::Reg(dst)), _) if ins.op0_register().is_gpr64() => match x86_mem(ins) {
            Some(Mem { base: None, offset, .. }) => Op::Address {
                dst,
                target: offset as usize,
            },
            Some(Mem {
                base: Some(src),
                offset,
                ..
            }) => Op::Add { dst, src, imm: offset },
            None => match x86_reg(ins.memory_index()) {
                Some(index) if ins.segment_prefix() == Register::None && !ins.is_ip_rel_memory_operand() => Op::Index {
                    dst,
                    base: x86_reg(ins.memory_base()),
                    index,
                    shift: ins.memory_index_scale().trailing_zeros() as u8,
                    offset: ins.memory_displacement64() as i64,
                },
                _ => Op::Other,
            },
        },
        (Mnemonic::Add, Some(Operand::Reg(dst)), Some(Operand::Reg(index)))
            if ins.op0_register().is_gpr64() && ins.op1_register().is_gpr64() =>
        {
            Op::Index {
                dst,
                base: Some(dst),
                index,
                shift: 0,
                offset: 0,
            }
        }
        (Mnemonic::Imul, Some(Operand::Reg(dst)), Some(by)) if scalar => match (x86_operand(ins, 2), by) {
            (Some(by @ Operand::Imm(_)), src @ (Operand::Reg(_) | Operand::Mem(_))) => Op::Multiply {
                dst,
                src,
                by,
                plus: None,
                size: width,
            },
            (None, by) if ins.op_count() == 2 => Op::Multiply {
                dst,
                src: Operand::Reg(dst),
                by,
                plus: None,
                size: width,
            },
            _ => Op::Other,
        },
        (Mnemonic::Shl, Some(Operand::Reg(dst)), Some(Operand::Imm(by))) if scalar => Op::ShiftLeft {
            dst,
            src: dst,
            by: by as u8,
            size: width,
        },
        (Mnemonic::Shl, Some(Operand::Reg(dst)), Some(Operand::Reg(by))) if scalar => Op::ShiftLeftBy {
            dst,
            src: dst,
            by,
            size: width,
        },
        (Mnemonic::And, Some(Operand::Reg(dst)), Some(Operand::Imm(imm))) if scalar => Op::And {
            dst,
            src: dst,
            imm: imm as u64 & x86_width(ins.op0_register()),
            size: width,
        },
        (Mnemonic::Add | Mnemonic::Sub, Some(Operand::Reg(dst)), Some(Operand::Imm(imm)))
            if ins.op0_register().is_gpr64() =>
        {
            Op::Add {
                dst,
                src: dst,
                imm: if ins.mnemonic() == Mnemonic::Sub { -imm } else { imm },
            }
        }
        (Mnemonic::Sub, Some(Operand::Reg(dst)), Some(Operand::Reg(amount)))
            if ins.op0_register().is_gpr64() && ins.op1_register().is_gpr64() =>
        {
            Op::Sub {
                dst,
                src: dst,
                amount,
                shift: 0,
            }
        }
        (Mnemonic::Push, Some(src), _) if !matches!(ins.code(), Code::Pushw_imm8 | Code::Push_rm16) => Op::Store {
            src,
            pair: None,
            mem: Mem {
                base: Some(Reg::SP),
                offset: -8,
                mode: Addressing::PreIndex,
            },
            size: 8,
        },
        (Mnemonic::Pop, Some(Operand::Reg(dst)), _) if ins.op0_register().is_gpr64() => Op::Load {
            dst,
            pair: None,
            mem: Mem {
                base: Some(Reg::SP),
                offset: 8,
                mode: Addressing::PostIndex,
            },
            size: 8,
        },
        (Mnemonic::And | Mnemonic::Or, Some(Operand::Mem(mem)), Some(Operand::Imm(imm))) if (1..=8).contains(&size) => {
            let unused = 64 - 8 * u32::from(size);
            let src = match (ins.mnemonic(), (imm as u64) << unused) {
                (Mnemonic::And, 0) => 0,
                (Mnemonic::Or, low) if low == u64::MAX << unused => -1,
                _ => return Op::Other,
            };
            Op::Store {
                src: Operand::Imm(src),
                pair: None,
                mem,
                size,
            }
        }
        (Mnemonic::Cmp | Mnemonic::Test, Some(lhs), Some(rhs)) => Op::Compare { lhs, rhs },
        _ => Op::Other,
    }
}

fn x86_width(register: Register) -> u64 {
    match register.size() {
        8 => u64::MAX,
        size => (1u64 << (8 * size)) - 1,
    }
}

pub fn arm64_code(bytes: &[u8], start: usize) -> Vec<Insn> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, word)| {
            let at = start + 4 * i;
            let word = u32::from_le_bytes(*word);
            let ins = arm64::decode(word, at);
            let op = arm64_op(word, ins);
            let (flags, condition) = arm64_flags(word, ins);
            Insn {
                at,
                len: 4,
                op,
                writes: arm64_writes(word, op),
                reads: arm64_reads(word, ins),
                mem: match op {
                    Op::Load { mem, .. } | Op::Store { mem, .. } => Some(mem),
                    Op::Other if word & ARM64_EXCLUSIVE_MASK == ARM64_EXCLUSIVE => Some(Mem {
                        base: Some(Reg((word >> 5 & 31) as u8)),
                        offset: 0,
                        mode: Addressing::Offset,
                    }),
                    _ => None,
                },
                flags,
                condition: condition.filter(|_| matches!(op, Op::Branch(_) | Op::Select { .. })),
            }
        })
        .collect()
}

const ARM64_WIDE: u32 = 1 << 31;
const ARM64_SHIFT_AMOUNT: u32 = 0x00c0_fc00;
const ARM64_SHIFT_TYPE: u32 = 0x00c0_0000;
const ARM64_CONDITIONAL_COMPARE_MASK: u32 = 0x7fe0_0410;
const ARM64_CONDITIONAL_COMPARE: u32 = 0x7a40_0000;
const ARM64_CONDITIONAL_COMPARE_IMMEDIATE: u32 = 1 << 11;
const ARM64_CONDITIONAL_COMPARE_SUBTRACT: u32 = 1 << 30;
const ARM64_HINT_MASK: u32 = 0xffff_e000;
const ARM64_HINT: u32 = 0xd503_2000;
const ARM64_MOVI_BITS_MASK: u32 = 0xbff8_fc00;
const ARM64_MOVI_BITS: u32 = 0x2f00_e400;
const ARM64_RETURN_MASK: u32 = 0xffff_fc1f;
const ARM64_RETURN: u32 = 0xd65f_0000;
const ARM64_LOAD_STORE_MASK: u32 = 0x0a00_0000;
const ARM64_LOAD_STORE: u32 = 0x0800_0000;
const ARM64_LOAD_STORE_SIMD: u32 = 1 << 26;
const ARM64_EXCLUSIVE_MASK: u32 = 0x3f00_0000;
const ARM64_EXCLUSIVE: u32 = 0x0800_0000;
const ARM64_SIMD_MASK: u32 = 0x0e00_0000;
const ARM64_SIMD: u32 = 0x0e00_0000;
const ARM64_EXTEND_WIDE: u32 = 0x6000;
const ARM64_INDEX_SCALED: u32 = 1 << 12;
const ARM64_LOAD_SIGNED: u32 = 1 << 23;
const ARM64_MULTIPLY_ADD_MASK: u32 = 0x7fe0_8000;
const ARM64_MULTIPLY_ADD: u32 = 0x1b00_0000;
const ARM64_MULTIPLY_LONG_MASK: u32 = 0xff60_8000;
const ARM64_MULTIPLY_LONG: u32 = 0x9b20_0000;
const ARM64_SHIFT_LEFT_BY_MASK: u32 = 0x7fe0_fc00;
const ARM64_SHIFT_LEFT_BY: u32 = 0x1ac0_2000;
const ARM64_UNSIGNED_BITFIELD_MASK: u32 = 0x7fc0_0000;
const ARM64_UNSIGNED_BITFIELD: u32 = 0x5300_0000;
const ARM64_LOGICAL_OPC: u32 = 0x6000_0000;
const ARM64_ANDS_IMMEDIATE_MASK: u32 = 0x7f80_0000;
const ARM64_ANDS_IMMEDIATE: u32 = 0x7200_0000;
const ARM64_ANDS_REGISTER_MASK: u32 = 0x7f20_0000;
const ARM64_ANDS_REGISTER: u32 = 0x6a00_0000;
const ARM64_NEGATED: u32 = 1 << 21;
const ARM64_FLAG_SETTING_MASK: u32 = 0x3fe0_0000;
const ARM64_CARRY_FLAGS: u32 = 0x3a00_0000;
const ARM64_CONDITIONAL_FLAGS: u32 = 0x3a40_0000;
const ARM64_FLOAT_COMPARE_MASK: u32 = 0xff20_fc07;
const ARM64_FLOAT_COMPARE: u32 = 0x1e20_2000;
const ARM64_FLOAT_COMPARE_ZERO: u32 = 1 << 3;
const ARM64_FLOAT_IMMEDIATE_MASK: u32 = 0xff20_1fe0;
const ARM64_FLOAT_IMMEDIATE: u32 = 0x1e20_1000;
const ARM64_FLOAT_MOVE_MASK: u32 = 0x7f3e_fc00;
const ARM64_FLOAT_MOVE: u32 = 0x1e26_0000;
const ARM64_FLOAT_MOVE_TO_VECTOR: u32 = 1 << 16;
const ARM64_FLOAT_CONDITIONAL_COMPARE_MASK: u32 = 0xff20_0c00;
const ARM64_FLOAT_CONDITIONAL_COMPARE: u32 = 0x1e20_0400;
const ARM64_MSR_NZCV_MASK: u32 = 0xffff_ffe0;
const ARM64_MSR_NZCV: u32 = 0xd51b_4200;
const ARM64_FLAG_OPS_MASK: u32 = 0xffff_ff1f;
const ARM64_FLAG_OPS: u32 = 0xd500_401f;

fn general(reg: u8) -> Reg {
    if reg == 31 { Reg::ZERO } else { Reg(reg) }
}

fn vector(reg: u8) -> Reg {
    Reg(32 + reg)
}

fn arm64_op(word: u32, ins: Ins) -> Op {
    let wide = word & ARM64_WIDE != 0;
    let loaded = |rt: u8, simd: bool| if simd { vector(rt) } else { general(rt) };
    match ins {
        Ins::Bl(target) => Op::Call(Target::Direct(target)),
        Ins::Blr(rn) => Op::Call(Target::Register(general(rn))),
        Ins::B(target) => Op::Jump(Target::Direct(target)),
        Ins::Br(rn) => Op::Jump(Target::Register(general(rn))),
        Ins::BCond { target, .. } | Ins::Cbz { target, .. } | Ins::Tbz { target, .. } => Op::Branch(target),
        Ins::Ret => Op::Return,
        Ins::Brk | Ins::Udf => Op::Trap,
        Ins::Adr { rd, target } => Op::Address {
            dst: general(rd),
            target,
        },
        Ins::Adrp { rd, page } => Op::Page { dst: general(rd), page },
        Ins::Add {
            rd,
            rn,
            imm,
            flags: false,
        } if wide => Op::Add {
            dst: Reg(rd),
            src: Reg(rn),
            imm,
        },
        Ins::Add {
            rd: 31,
            rn,
            imm,
            flags: true,
        } => Op::Compare {
            lhs: Operand::Reg(Reg(rn)),
            rhs: Operand::Imm(-imm),
        },
        Ins::Add {
            rd,
            rn,
            imm,
            flags: true,
        } if wide => Op::Add {
            dst: Reg(rd),
            src: Reg(rn),
            imm,
        },
        Ins::AddReg {
            rd: 31,
            rn,
            rm,
            sub: true,
            flags: true,
            extended: false,
        } if word & ARM64_SHIFT_AMOUNT == 0 => Op::Compare {
            lhs: Operand::Reg(general(rn)),
            rhs: Operand::Reg(general(rm)),
        },
        Ins::AddReg {
            rd,
            rn,
            rm,
            sub: false,
            flags: false,
            extended,
        } if wide && word & ARM64_SHIFT_TYPE == 0 && (!extended || word & ARM64_EXTEND_WIDE == ARM64_EXTEND_WIDE) => {
            let (shift, dst, base) = if extended {
                ((word >> 10 & 7) as u8, Reg(rd), Reg(rn))
            } else {
                ((word >> 10 & 63) as u8, general(rd), general(rn))
            };
            Op::Index {
                dst,
                base: Some(base),
                index: general(rm),
                shift,
                offset: 0,
            }
        }
        Ins::AddReg {
            rd,
            rn,
            rm,
            sub: true,
            flags,
            extended,
        } if wide && word & ARM64_SHIFT_TYPE == 0 && (!flags || rd != 31) => {
            let (shift, dst, src) = if extended {
                ((word >> 10 & 7) as u8, Reg(rd), Reg(rn))
            } else {
                ((word >> 10 & 63) as u8, general(rd), general(rn))
            };
            Op::Sub {
                dst,
                src,
                amount: general(rm),
                shift,
            }
        }
        Ins::Load {
            rt,
            rn,
            offset,
            size,
            mode,
            simd,
        } => Op::Load {
            dst: loaded(rt, simd),
            pair: None,
            mem: Mem {
                base: Some(Reg(rn)),
                offset,
                mode,
            },
            size,
        },
        Ins::LoadIndexed { rt, rn, rm, size, simd } => Op::LoadIndexed {
            dst: loaded(rt, simd),
            base: Some(Reg(rn)),
            index: general(rm),
            shift: if word & ARM64_INDEX_SCALED != 0 {
                size.trailing_zeros() as u8
            } else {
                0
            },
            offset: 0,
            size,
            signed: !simd && word & ARM64_LOAD_SIGNED != 0,
        },
        Ins::LoadPair {
            rt,
            rt2,
            rn,
            offset,
            size,
            mode,
            simd,
        } => Op::Load {
            dst: loaded(rt, simd),
            pair: Some(loaded(rt2, simd)),
            mem: Mem {
                base: Some(Reg(rn)),
                offset,
                mode,
            },
            size,
        },
        Ins::Store {
            rt,
            rn,
            offset,
            size,
            mode,
            simd,
        } => Op::Store {
            src: Operand::Reg(loaded(rt, simd)),
            pair: None,
            mem: Mem {
                base: Some(Reg(rn)),
                offset,
                mode,
            },
            size,
        },
        Ins::StorePair {
            rt,
            rt2,
            rn,
            offset,
            size,
            mode,
            simd,
        } => Op::Store {
            src: Operand::Reg(loaded(rt, simd)),
            pair: Some(loaded(rt2, simd)),
            mem: Mem {
                base: Some(Reg(rn)),
                offset,
                mode,
            },
            size,
        },
        Ins::Mov { rd, imm } if rd != 31 => Op::Immediate {
            dst: Reg(rd),
            value: imm,
        },
        Ins::MovReg { rd, rm: 31 } if rd != 31 => Op::Immediate { dst: Reg(rd), value: 0 },
        Ins::MovReg { rd, rm } if rd != 31 && wide => Op::Move {
            dst: Reg(rd),
            src: Reg(rm),
        },
        Ins::MoviBytes { rd, imm } => Op::Immediate {
            dst: vector(rd),
            value: u64::from(imm) * 0x0101_0101_0101_0101,
        },
        Ins::Other if word & ARM64_MOVI_BITS_MASK == ARM64_MOVI_BITS => {
            let bits = (word >> 11 & 0xe0) | (word >> 5 & 31);
            Op::Immediate {
                dst: vector((word & 31) as u8),
                value: (0..8)
                    .filter(|bit| bits >> bit & 1 != 0)
                    .fold(0, |value, bit| value | 0xff << (8 * bit)),
            }
        }
        Ins::Other if word & ARM64_CONDITIONAL_COMPARE_MASK == ARM64_CONDITIONAL_COMPARE => {
            let rm = (word >> 16 & 31) as u8;
            Op::Compare {
                lhs: Operand::Reg(general((word >> 5 & 31) as u8)),
                rhs: if word & ARM64_CONDITIONAL_COMPARE_IMMEDIATE == 0 {
                    Operand::Reg(general(rm))
                } else {
                    Operand::Imm(i64::from(rm))
                },
            }
        }
        Ins::Csel { rd, rn, rm, .. } => Op::Select {
            dst: general(rd),
            yes: Operand::Reg(general(rn)),
            no: Operand::Reg(general(rm)),
        },
        Ins::Csinc { rd, rn: 31, rm: 31, .. } => Op::Select {
            dst: general(rd),
            yes: Operand::Imm(1),
            no: Operand::Imm(0),
        },
        Ins::Csinc { rd, rn, rm: 31, .. } => Op::Select {
            dst: general(rd),
            yes: Operand::Reg(general(rn)),
            no: Operand::Imm(1),
        },
        Ins::Csneg { rd, rn, rm: 31, .. } => Op::Select {
            dst: general(rd),
            yes: Operand::Reg(general(rn)),
            no: Operand::Imm(0),
        },
        Ins::And { rd, rn, imm } => Op::And {
            dst: Reg(rd),
            src: general(rn),
            imm,
            size: if wide { 8 } else { 4 },
        },
        Ins::Other if word & ARM64_ANDS_IMMEDIATE_MASK == ARM64_ANDS_IMMEDIATE => {
            match arm64::decode(word & !ARM64_LOGICAL_OPC, 0) {
                Ins::And { rd, rn, imm } => Op::And {
                    dst: general(rd),
                    src: general(rn),
                    imm,
                    size: if wide { 8 } else { 4 },
                },
                _ => Op::Other,
            }
        }
        Ins::Movk { rd, imm, shift } => Op::Insert {
            dst: general(rd),
            value: imm,
            shift,
            size: if wide { 8 } else { 4 },
        },
        Ins::Other if word & ARM64_FLOAT_IMMEDIATE_MASK == ARM64_FLOAT_IMMEDIATE && word >> 22 & 3 < 2 => {
            let imm8 = u64::from(word >> 13 & 0xff);
            let (sign, high, low, fraction) = (imm8 >> 7, imm8 >> 6 & 1, imm8 >> 4 & 3, imm8 & 15);
            let value = if word >> 22 & 1 == 0 {
                sign << 31 | (high ^ 1) << 30 | (high * 0x1f) << 25 | low << 23 | fraction << 19
            } else {
                sign << 63 | (high ^ 1) << 62 | (high * 0xff) << 54 | low << 52 | fraction << 48
            };
            Op::Immediate {
                dst: vector((word & 31) as u8),
                value,
            }
        }
        Ins::Other if word & ARM64_FLOAT_MOVE_MASK == ARM64_FLOAT_MOVE && (word >> 22 & 3) == (word >> 31) => {
            let (rd, rn) = ((word & 31) as u8, (word >> 5 & 31) as u8);
            if word & ARM64_FLOAT_MOVE_TO_VECTOR != 0 {
                Op::Move {
                    dst: vector(rd),
                    src: general(rn),
                }
            } else {
                Op::Move {
                    dst: general(rd),
                    src: vector(rn),
                }
            }
        }
        Ins::Other
            if word & ARM64_MULTIPLY_ADD_MASK == ARM64_MULTIPLY_ADD
                || word & ARM64_MULTIPLY_LONG_MASK == ARM64_MULTIPLY_LONG =>
        {
            let ra = (word >> 10 & 31) as u8;
            Op::Multiply {
                dst: general((word & 31) as u8),
                src: Operand::Reg(general((word >> 5 & 31) as u8)),
                by: Operand::Reg(general((word >> 16 & 31) as u8)),
                plus: (ra != 31).then_some(Reg(ra)),
                size: if wide { 8 } else { 4 },
            }
        }
        Ins::Other if word & ARM64_SHIFT_LEFT_BY_MASK == ARM64_SHIFT_LEFT_BY => Op::ShiftLeftBy {
            dst: general((word & 31) as u8),
            src: general((word >> 5 & 31) as u8),
            by: general((word >> 16 & 31) as u8),
            size: if wide { 8 } else { 4 },
        },
        Ins::Other if word & ARM64_UNSIGNED_BITFIELD_MASK == ARM64_UNSIGNED_BITFIELD | (word & ARM64_WIDE) >> 9 => {
            let bits = if wide { 64 } else { 32 };
            let (immr, imms) = (word >> 16 & 63, word >> 10 & 63);
            if imms == bits - 1 || imms + 1 != immr {
                return Op::Other;
            }
            Op::ShiftLeft {
                dst: general((word & 31) as u8),
                src: general((word >> 5 & 31) as u8),
                by: (bits - 1 - imms) as u8,
                size: (bits / 8) as u8,
            }
        }
        _ => Op::Other,
    }
}

fn arm64_cond(cond: u8) -> Cond {
    [
        Cond::Equal,
        Cond::NotEqual,
        Cond::AboveOrEqual,
        Cond::Below,
        Cond::Negative,
        Cond::NotNegative,
        Cond::Overflow,
        Cond::NoOverflow,
        Cond::Above,
        Cond::BelowOrEqual,
        Cond::GreaterOrEqual,
        Cond::Less,
        Cond::Greater,
        Cond::LessOrEqual,
        Cond::Always,
        Cond::Always,
    ][usize::from(cond & 15)]
}

fn arm64_flags(word: u32, ins: Ins) -> (Flags, Option<Condition>) {
    let size = if word & ARM64_WIDE != 0 { 8 } else { 4 };
    let compared = |lhs: Operand, rhs: Operand, and: bool| {
        Flags::Compared(match (lhs, rhs) {
            (Operand::Reg(lhs), Operand::Reg(rhs)) if and && lhs == rhs => Compared {
                lhs: Operand::Reg(lhs),
                rhs: Operand::Imm(0),
                and: false,
                size,
            },
            _ => Compared { lhs, rhs, and, size },
        })
    };
    let zero = |rt: u8, rhs: i64, and: bool, size: u8, nonzero: bool| {
        let compared = Compared {
            lhs: Operand::Reg(general(rt)),
            rhs: Operand::Imm(rhs),
            and,
            size,
        };
        Some(Condition::Compared(
            compared,
            if nonzero { Cond::NotEqual } else { Cond::Equal },
        ))
    };
    match ins {
        Ins::BCond { cond, .. } => (Flags::Kept, Some(Condition::Flags(arm64_cond(cond)))),
        Ins::Cbz { rt, nonzero, .. } => (Flags::Kept, zero(rt, 0, false, size, nonzero)),
        Ins::Tbz { rt, bit, nonzero, .. } => (
            Flags::Kept,
            zero(rt, 1 << bit, true, if bit < 32 { 4 } else { 8 }, nonzero),
        ),
        Ins::Csel { cond, .. } | Ins::Csneg { cond, .. } => (Flags::Kept, Some(Condition::Flags(arm64_cond(cond)))),
        Ins::Csinc {
            rn: 31, rm: 31, cond, ..
        } => (Flags::Kept, Some(Condition::Flags(arm64_cond(cond ^ 1)))),
        Ins::Csinc { cond, .. } => (Flags::Kept, Some(Condition::Flags(arm64_cond(cond)))),
        Ins::Add {
            rn, imm, flags: true, ..
        } => (compared(Operand::Reg(Reg(rn)), Operand::Imm(-imm), false), None),
        Ins::AddReg {
            rn,
            rm,
            sub: true,
            flags: true,
            extended: false,
            ..
        } if word & ARM64_SHIFT_AMOUNT == 0 => (
            compared(Operand::Reg(general(rn)), Operand::Reg(general(rm)), false),
            None,
        ),
        Ins::AddReg { flags: true, .. } | Ins::Bl(_) | Ins::Blr(_) => (Flags::Changed, None),
        _ if word & ARM64_CONDITIONAL_COMPARE_MASK & !ARM64_CONDITIONAL_COMPARE_SUBTRACT == ARM64_CONDITIONAL_FLAGS => {
            let rm = (word >> 16 & 31) as u8;
            let rhs = match (
                word & ARM64_CONDITIONAL_COMPARE_IMMEDIATE != 0,
                word & ARM64_CONDITIONAL_COMPARE_SUBTRACT != 0,
            ) {
                (true, true) => Operand::Imm(i64::from(rm)),
                (true, false) => Operand::Imm(-i64::from(rm)),
                (false, true) => Operand::Reg(general(rm)),
                (false, false) => return (Flags::Changed, None),
            };
            let compared = Compared {
                lhs: Operand::Reg(general((word >> 5 & 31) as u8)),
                rhs,
                and: false,
                size,
            };
            (Flags::Conditional(compared, arm64_cond((word >> 12 & 15) as u8)), None)
        }
        _ if word & ARM64_ANDS_IMMEDIATE_MASK == ARM64_ANDS_IMMEDIATE => {
            let flags = match arm64::decode(word & !ARM64_LOGICAL_OPC, 0) {
                Ins::And { rn, imm, .. } => compared(Operand::Reg(general(rn)), Operand::Imm(imm as i64), true),
                _ => Flags::Changed,
            };
            (flags, None)
        }
        _ if word & ARM64_ANDS_REGISTER_MASK == ARM64_ANDS_REGISTER && word & ARM64_SHIFT_AMOUNT == 0 => (
            compared(
                Operand::Reg(general((word >> 5 & 31) as u8)),
                Operand::Reg(general((word >> 16 & 31) as u8)),
                true,
            ),
            None,
        ),
        _ if word & ARM64_FLOAT_COMPARE_MASK == ARM64_FLOAT_COMPARE && word >> 22 & 3 < 2 => {
            let rhs = if word & ARM64_FLOAT_COMPARE_ZERO != 0 {
                Operand::Imm(0)
            } else {
                Operand::Reg(vector((word >> 16 & 31) as u8))
            };
            let compared = Compared {
                lhs: Operand::Reg(vector((word >> 5 & 31) as u8)),
                rhs,
                and: false,
                size: if word >> 22 & 1 != 0 { 8 } else { 4 },
            };
            (Flags::Float(compared), None)
        }
        _ if [
            (ARM64_ANDS_REGISTER_MASK & !ARM64_NEGATED, ARM64_ANDS_REGISTER),
            (ARM64_FLAG_SETTING_MASK, ARM64_CARRY_FLAGS),
            (ARM64_FLAG_SETTING_MASK, ARM64_CONDITIONAL_FLAGS),
            (ARM64_FLOAT_COMPARE_MASK, ARM64_FLOAT_COMPARE),
            (ARM64_FLOAT_CONDITIONAL_COMPARE_MASK, ARM64_FLOAT_CONDITIONAL_COMPARE),
            (ARM64_MSR_NZCV_MASK, ARM64_MSR_NZCV),
            (ARM64_FLAG_OPS_MASK, ARM64_FLAG_OPS),
        ]
        .iter()
        .any(|&(mask, value)| word & mask == value) =>
        {
            (Flags::Changed, None)
        }
        _ => (Flags::Kept, None),
    }
}

fn arm64_writes(word: u32, op: Op) -> u64 {
    let written = |mem: Mem| match (mem.mode, mem.base) {
        (Addressing::PreIndex | Addressing::PostIndex, Some(base)) => base.bit(),
        _ => 0,
    };
    match op {
        Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap | Op::Compare { .. } => 0,
        Op::Load { dst, pair, mem, .. } => dst.bit() | pair.map_or(0, Reg::bit) | written(mem),
        Op::Store { mem, .. } => written(mem),
        Op::Address { dst, .. }
        | Op::Page { dst, .. }
        | Op::Add { dst, .. }
        | Op::Sub { dst, .. }
        | Op::Move { dst, .. }
        | Op::Immediate { dst, .. }
        | Op::Multiply { dst, .. }
        | Op::ShiftLeft { dst, .. }
        | Op::ShiftLeftBy { dst, .. }
        | Op::Index { dst, .. }
        | Op::And { dst, .. }
        | Op::Select { dst, .. }
        | Op::Insert { dst, .. }
        | Op::LoadIndexed { dst, .. } => dst.bit(),
        Op::Copy { dst, src, count, .. } => dst.bit() | src.bit() | count.bit(),
        Op::Other if word & ARM64_HINT_MASK == ARM64_HINT || word == arm64::NOP => 0,
        Op::Other if word & ARM64_FLOAT_COMPARE_MASK == ARM64_FLOAT_COMPARE => 0,
        Op::Other => {
            let fields = [word & 31, word >> 5 & 31, word >> 10 & 31, word >> 16 & 31];
            let general = fields
                .into_iter()
                .filter(|&reg| arm64::writes_gpr(word, reg as u8))
                .fold(0, |mask, reg| mask | 1u64 << reg);
            let sp = if arm64::writes_sp(word) { Reg::SP.bit() } else { 0 };
            general | sp | vector((word & 31) as u8).bit()
        }
    }
}

fn arm64_reads(word: u32, ins: Ins) -> u64 {
    let field = |at: u32| (word >> at & 31) as u8;
    let held = |rt: u8, simd: bool| if simd { vector(rt) } else { general(rt) }.bit();
    let base = |rn: u8| Reg(rn).bit();
    match ins {
        Ins::Adrp { .. }
        | Ins::Adr { .. }
        | Ins::Mov { .. }
        | Ins::MoviBytes { .. }
        | Ins::Bl(_)
        | Ins::B(_)
        | Ins::BCond { .. }
        | Ins::Brk
        | Ins::Udf
        | Ins::Nop => 0,
        Ins::Add { rn, .. } | Ins::Load { rn, .. } | Ins::LoadPair { rn, .. } => base(rn),
        Ins::AddReg { rn, rm, extended, .. } => general(rm).bit() | if extended { base(rn) } else { general(rn).bit() },
        Ins::LoadIndexed { rn, rm, .. } => base(rn) | general(rm).bit(),
        Ins::Store { rt, rn, simd, .. } => base(rn) | held(rt, simd),
        Ins::StoreIndexed { rt, rn, rm, simd, .. } => base(rn) | general(rm).bit() | held(rt, simd),
        Ins::StorePair { rt, rt2, rn, simd, .. } => base(rn) | held(rt, simd) | held(rt2, simd),
        Ins::MovReg { rm: rn, .. }
        | Ins::And { rn, .. }
        | Ins::Movk { rd: rn, .. }
        | Ins::Br(rn)
        | Ins::Blr(rn)
        | Ins::Cbz { rt: rn, .. }
        | Ins::Tbz { rt: rn, .. } => general(rn).bit(),
        Ins::Csel { rn, rm, .. } | Ins::Csinc { rn, rm, .. } | Ins::Csneg { rn, rm, .. } => {
            general(rn).bit() | general(rm).bit()
        }
        Ins::Ret if word & ARM64_RETURN_MASK == ARM64_RETURN => general(field(5)).bit(),
        Ins::Ret => Reg(30).bit(),
        Ins::Other if word & ARM64_HINT_MASK == ARM64_HINT => 0,
        Ins::Other if word & ARM64_LOAD_STORE_MASK == ARM64_LOAD_STORE => {
            let simd = word & ARM64_LOAD_STORE_SIMD != 0;
            base(field(5)) | general(field(16)).bit() | held(field(0), simd) | held(field(10), simd)
        }
        Ins::Other if word & ARM64_SIMD_MASK == ARM64_SIMD => [0, 5, 10, 16]
            .into_iter()
            .fold(general(field(5)).bit(), |mask, at| mask | vector(field(at)).bit()),
        Ins::Other => [0, 5, 10, 16]
            .into_iter()
            .fold(0, |mask, at| mask | general(field(at)).bit()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: usize = 0x1000;

    fn x86(bytes: &[u8]) -> Vec<Op> {
        x86_code(bytes, AT).into_iter().map(|insn| insn.op).collect()
    }

    fn arm64(words: &[u32]) -> Vec<Op> {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        arm64_code(&bytes, AT).into_iter().map(|insn| insn.op).collect()
    }

    #[test]
    fn x86_moves_loads_and_stores_decode_to_the_shared_form() {
        // ASM: mov rax, [rcx+0x10], mov [rsp+0x20], rcx, mov rsi, rdx, mov ecx, 0x160, xor edx, edx
        let ops = x86(&[
            0x48, 0x8b, 0x41, 0x10, 0x48, 0x89, 0x4c, 0x24, 0x20, 0x48, 0x89, 0xd6, 0xb9, 0x60, 0x01, 0x00, 0x00, 0x31,
            0xd2,
        ]);
        assert_eq!(
            ops,
            [
                Op::Load {
                    dst: Reg(0),
                    pair: None,
                    mem: Mem::at(Reg(1), 0x10),
                    size: 8
                },
                Op::Store {
                    src: Operand::Reg(Reg(1)),
                    pair: None,
                    mem: Mem::at(Reg::SP, 0x20),
                    size: 8
                },
                Op::Move {
                    dst: Reg(6),
                    src: Reg(2)
                },
                Op::Immediate {
                    dst: Reg(1),
                    value: 0x160
                },
                Op::Immediate { dst: Reg(2), value: 0 },
            ]
        );
    }

    #[test]
    fn x86_and_with_0_and_or_with_minus_1_decode_as_stores() {
        // ASM: and word [rsi+0x51], 0, or qword [rdx+0x10], -1, or byte [rax], 0xff, and dword [rcx], 1,
        // or qword [rdx], 1
        let ops = x86(&[
            0x66, 0x83, 0x66, 0x51, 0x00, 0x48, 0x83, 0x4a, 0x10, 0xff, 0x80, 0x08, 0xff, 0x83, 0x21, 0x01, 0x48, 0x83,
            0x0a, 0x01,
        ]);
        let store = |src: i64, mem: Mem, size: u8| Op::Store {
            src: Operand::Imm(src),
            pair: None,
            mem,
            size,
        };
        assert_eq!(
            ops,
            [
                store(0, Mem::at(Reg(6), 0x51), 2),
                store(-1, Mem::at(Reg(2), 0x10), 8),
                store(-1, Mem::at(Reg(0), 0), 1),
                Op::Other,
                Op::Other,
            ]
        );
    }

    #[test]
    fn x86_flow_and_stack_ops_decode_to_the_shared_form() {
        // ASM: push rbx, sub rsp, 0x28, lea rax, [rip+0x10], call +0, cmp rax, [rbx+0x30], je +0, pop rbx, ret
        let code = x86_code(
            &[
                0x53, 0x48, 0x83, 0xec, 0x28, 0x48, 0x8d, 0x05, 0x10, 0x00, 0x00, 0x00, 0xe8, 0x00, 0x00, 0x00, 0x00,
                0x48, 0x3b, 0x43, 0x30, 0x74, 0x00, 0x5b, 0xc3,
            ],
            AT,
        );
        let ops: Vec<Op> = code.iter().map(|insn| insn.op).collect();
        assert_eq!(
            ops,
            [
                Op::Store {
                    src: Operand::Reg(Reg(3)),
                    pair: None,
                    mem: Mem {
                        base: Some(Reg::SP),
                        offset: -8,
                        mode: Addressing::PreIndex
                    },
                    size: 8
                },
                Op::Add {
                    dst: Reg::SP,
                    src: Reg::SP,
                    imm: -0x28
                },
                Op::Address {
                    dst: Reg(0),
                    target: AT + 12 + 0x10
                },
                Op::Call(Target::Direct(AT + 17)),
                Op::Compare {
                    lhs: Operand::Reg(Reg(0)),
                    rhs: Operand::Mem(Mem::at(Reg(3), 0x30))
                },
                Op::Branch(AT + 23),
                Op::Load {
                    dst: Reg(3),
                    pair: None,
                    mem: Mem {
                        base: Some(Reg::SP),
                        offset: 8,
                        mode: Addressing::PostIndex
                    },
                    size: 8
                },
                Op::Return,
            ]
        );
        assert_eq!(code[0].writes, Reg::SP.bit());
        assert_eq!(code[3].writes, 0);
        assert_eq!(code[6].writes, Reg(3).bit() | Reg::SP.bit());
    }

    #[test]
    fn x86_instructions_outside_the_shared_form_name_what_they_write() {
        // ASM: mov al, [rcx+rdx*8], popcnt rcx, rdx
        let code = x86_code(&[0x8a, 0x04, 0xd1, 0xf3, 0x48, 0x0f, 0xb8, 0xca], AT);
        assert_eq!(code[0].op, Op::Other);
        assert_eq!(code[0].writes, Reg(0).bit());
        assert_eq!(code[1].op, Op::Other);
        assert_eq!(code[1].writes, Reg(1).bit());
    }

    #[test]
    fn arm64_loads_stores_and_moves_decode_to_the_shared_form() {
        // ASM: ldr x0, [x1, #8], str x1, [sp, #0x18], stp x29, x30, [sp, #-16]!, mov x19, x1, mov w1, #5,
        // ldp x1, x2, [x19, #0x50], str xzr, [x0]
        let ops = arm64(&[
            0xf940_0420,
            0xf900_0fe1,
            0xa9bf_7bfd,
            0xaa01_03f3,
            0x5280_00a1,
            0xa945_0a61,
            0xf900_001f,
        ]);
        assert_eq!(
            ops,
            [
                Op::Load {
                    dst: Reg(0),
                    pair: None,
                    mem: Mem::at(Reg(1), 8),
                    size: 8
                },
                Op::Store {
                    src: Operand::Reg(Reg(1)),
                    pair: None,
                    mem: Mem::at(Reg::SP, 0x18),
                    size: 8
                },
                Op::Store {
                    src: Operand::Reg(Reg(29)),
                    pair: Some(Reg(30)),
                    mem: Mem {
                        base: Some(Reg::SP),
                        offset: -16,
                        mode: Addressing::PreIndex
                    },
                    size: 8
                },
                Op::Move {
                    dst: Reg(19),
                    src: Reg(1)
                },
                Op::Immediate { dst: Reg(1), value: 5 },
                Op::Load {
                    dst: Reg(1),
                    pair: Some(Reg(2)),
                    mem: Mem::at(Reg(19), 0x50),
                    size: 8
                },
                Op::Store {
                    src: Operand::Reg(Reg::ZERO),
                    pair: None,
                    mem: Mem::at(Reg(0), 0),
                    size: 8
                },
            ]
        );
    }

    #[test]
    fn arm64_flow_compares_and_addresses_decode_to_the_shared_form() {
        let adrp = arm64::encode_adrp(AT, 8, 0x5000).unwrap();
        let add = arm64::encode_add_imm(8, 8, 0x10).unwrap();
        // ASM: adrp x8, 0x5000, add x8, x8, #0x10, sub sp, sp, #0x20, cmp x1, x9, ccmp x1, x9, #0, ne, cmp x0, #7,
        // bl +8, b.eq +8, ret
        let ops = arm64(&[
            adrp,
            add,
            0xd100_83ff,
            0xeb09_003f,
            0xfa49_1020,
            0xf100_1c1f,
            0x9400_0002,
            0x5400_0040,
            0xd65f_03c0,
        ]);
        assert_eq!(
            ops,
            [
                Op::Page {
                    dst: Reg(8),
                    page: 0x5000
                },
                Op::Add {
                    dst: Reg(8),
                    src: Reg(8),
                    imm: 0x10
                },
                Op::Add {
                    dst: Reg::SP,
                    src: Reg::SP,
                    imm: -0x20
                },
                Op::Compare {
                    lhs: Operand::Reg(Reg(1)),
                    rhs: Operand::Reg(Reg(9))
                },
                Op::Compare {
                    lhs: Operand::Reg(Reg(1)),
                    rhs: Operand::Reg(Reg(9))
                },
                Op::Compare {
                    lhs: Operand::Reg(Reg(0)),
                    rhs: Operand::Imm(7)
                },
                Op::Call(Target::Direct(AT + 6 * 4 + 8)),
                Op::Branch(AT + 7 * 4 + 8),
                Op::Return,
            ]
        );
    }

    #[test]
    fn arm64_conditional_compares_name_what_they_compare_and_when() {
        // ASM: ccmp x8, #2, #0, ne, ccmn w8, #1, #4, eq, ccmn x1, x9, #0, ne
        let bytes: Vec<u8> = [0xfa42_1900u32, 0x3a41_0904, 0xba49_1020]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let flags: Vec<Flags> = arm64_code(&bytes, AT).iter().map(|insn| insn.flags).collect();
        assert_eq!(
            flags,
            [
                Flags::Conditional(
                    compared(Operand::Reg(Reg(8)), Operand::Imm(2), false, 8),
                    Cond::NotEqual
                ),
                Flags::Conditional(compared(Operand::Reg(Reg(8)), Operand::Imm(-1), false, 4), Cond::Equal),
                Flags::Changed,
            ]
        );
    }

    #[test]
    fn arm64_instructions_outside_the_shared_form_name_what_they_write() {
        // ASM: csinv x3, x4, x5, eq, rbit x6, x7, stp x1, x2, [x9], #16
        let bytes: Vec<u8> = [0xda85_0083u32, 0xdac0_00e6, 0xa881_0921]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let code = arm64_code(&bytes, AT);
        assert_eq!((code[0].op, code[0].writes & 0xffff_ffff), (Op::Other, Reg(3).bit()));
        assert_eq!((code[1].op, code[1].writes & 0xffff_ffff), (Op::Other, Reg(6).bit()));
        assert_eq!(code[2].writes, Reg(9).bit());
    }

    #[test]
    fn x86_reads_name_the_registers_an_instruction_reads() {
        // ASM: mov rax, [rcx+0x10], mov [rsp+0x20], rcx, xor edx, edx, add rax, rdx, cmp rax, [rbx+0x30], call rax
        let code = x86_code(
            &[
                0x48, 0x8b, 0x41, 0x10, 0x48, 0x89, 0x4c, 0x24, 0x20, 0x31, 0xd2, 0x48, 0x01, 0xd0, 0x48, 0x3b, 0x43,
                0x30, 0xff, 0xd0,
            ],
            AT,
        );
        let reads: Vec<u64> = code.iter().map(|insn| insn.reads).collect();
        assert_eq!(
            reads[..5],
            [
                Reg(1).bit(),
                Reg(1).bit() | Reg::SP.bit(),
                0,
                Reg(0).bit() | Reg(2).bit(),
                Reg(0).bit() | Reg(3).bit(),
            ]
        );
        assert_eq!(reads[5] & !Reg::SP.bit(), Reg(0).bit());
    }

    #[test]
    fn arm64_reads_name_the_registers_an_instruction_reads() {
        // ASM: ldr x0, [x1, #8], str x1, [sp, #0x18], stp x29, x30, [sp, #-16]!, csel x3, x4, x5, eq, mov w1, #5,
        // cbz x0, +12, blr x9, ret, madd x0, x1, x2, x3
        let bytes: Vec<u8> = [
            0xf940_0420u32,
            0xf900_0fe1,
            0xa9bf_7bfd,
            0x9a85_0083,
            0x5280_00a1,
            0xb400_0060,
            0xd63f_0120,
            0xd65f_03c0,
            0x9b02_0c20,
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
        let code = arm64_code(&bytes, AT);
        let reads: Vec<u64> = code.iter().map(|insn| insn.reads).collect();
        assert_eq!(
            reads[..8],
            [
                Reg(1).bit(),
                Reg(1).bit() | Reg::SP.bit(),
                Reg(29).bit() | Reg(30).bit() | Reg::SP.bit(),
                Reg(4).bit() | Reg(5).bit(),
                0,
                Reg(0).bit(),
                Reg(9).bit(),
                Reg(30).bit(),
            ]
        );
        let sources = Reg(1).bit() | Reg(2).bit() | Reg(3).bit();
        assert_eq!(reads[8] & sources, sources);
    }

    #[test]
    fn vector_immediates_decode_to_the_shared_form_on_both_isas() {
        // ASM: xorps xmm0, xmm0, pxor xmm1, xmm1, vxorps xmm2, xmm2, xmm2, xorps xmm3, xmm4
        let ops = x86(&[
            0x0f, 0x57, 0xc0, 0x66, 0x0f, 0xef, 0xc9, 0xc5, 0xe8, 0x57, 0xd2, 0x0f, 0x57, 0xdc,
        ]);
        assert_eq!(
            ops,
            [
                Op::Immediate { dst: Reg(32), value: 0 },
                Op::Immediate { dst: Reg(33), value: 0 },
                Op::Immediate { dst: Reg(34), value: 0 },
                Op::Other,
            ]
        );
        // ASM: movi v0.16b, #4, movi v1.2d, #0, movi v2.2d, #0xff00ff00ff00ff00, movi d3, #0xff
        let ops = arm64(&[0x4f00_e480, 0x6f00_e401, 0x6f05_e542, 0x2f00_e423]);
        assert_eq!(
            ops,
            [
                Op::Immediate {
                    dst: Reg(32),
                    value: 0x0404_0404_0404_0404
                },
                Op::Immediate { dst: Reg(33), value: 0 },
                Op::Immediate {
                    dst: Reg(34),
                    value: 0xff00_ff00_ff00_ff00
                },
                Op::Immediate {
                    dst: Reg(35),
                    value: 0xff
                },
            ]
        );
    }

    fn compared(lhs: Operand, rhs: Operand, and: bool, size: u8) -> Compared {
        Compared { lhs, rhs, and, size }
    }

    #[test]
    fn branch_conditions_and_tested_registers_decode_on_both_isas() {
        // ASM: test rax, rax, je +0, cmp byte [rcx+0x10], 2, jne +0, cmp eax, 5, ja +0, test al, 8, je +0
        let code = x86_code(
            &[
                0x48, 0x85, 0xc0, 0x74, 0x00, 0x80, 0x79, 0x10, 0x02, 0x75, 0x00, 0x83, 0xf8, 0x05, 0x77, 0x00, 0xa8,
                0x08, 0x74, 0x00,
            ],
            AT,
        );
        let seen: Vec<(Flags, Option<Condition>)> = code.iter().map(|insn| (insn.flags, insn.condition)).collect();
        let flags = |cond| (Flags::Kept, Some(Condition::Flags(cond)));
        assert_eq!(
            seen,
            [
                (
                    Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(0), false, 8)),
                    None
                ),
                flags(Cond::Equal),
                (
                    Flags::Compared(compared(Operand::Mem(Mem::at(Reg(1), 0x10)), Operand::Imm(2), false, 1)),
                    None
                ),
                flags(Cond::NotEqual),
                (
                    Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(5), false, 4)),
                    None
                ),
                flags(Cond::Above),
                (
                    Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(8), true, 1)),
                    None
                ),
                flags(Cond::Equal),
            ]
        );
        // ASM: cbz x0, +8, cbnz w1, +8, tbz w3, #0, +8, tbnz x2, #33, +8, cmp w8, #2, b.ne +8, b.hi +8
        let bytes: Vec<u8> = [
            0xb400_0040u32,
            0x3500_0041,
            0x3600_0043,
            0xb708_0042,
            0x7100_091f,
            0x5400_0041,
            0x5400_0048,
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
        let code = arm64_code(&bytes, AT);
        let seen: Vec<(Flags, Option<Condition>)> = code.iter().map(|insn| (insn.flags, insn.condition)).collect();
        let own = |reg, rhs, and, size, cond| {
            (
                Flags::Kept,
                Some(Condition::Compared(
                    compared(Operand::Reg(Reg(reg)), Operand::Imm(rhs), and, size),
                    cond,
                )),
            )
        };
        assert_eq!(
            seen,
            [
                own(0, 0, false, 8, Cond::Equal),
                own(1, 0, false, 4, Cond::NotEqual),
                own(3, 1, true, 4, Cond::Equal),
                own(2, 1 << 33, true, 8, Cond::NotEqual),
                (
                    Flags::Compared(compared(Operand::Reg(Reg(8)), Operand::Imm(2), false, 4)),
                    None
                ),
                flags(Cond::NotEqual),
                flags(Cond::Above),
            ]
        );
    }

    #[test]
    fn flag_setting_instructions_with_a_destination_decode_on_both_isas() {
        // ASM: sub rax, 5, inc rax, test ah, ah, mov rsi, rdx
        let code = x86_code(
            &[0x48, 0x83, 0xe8, 0x05, 0x48, 0xff, 0xc0, 0x84, 0xe4, 0x48, 0x89, 0xd6],
            AT,
        );
        assert_eq!(
            code[0].op,
            Op::Add {
                dst: Reg(0),
                src: Reg(0),
                imm: -5
            }
        );
        let flags: Vec<Flags> = code.iter().map(|insn| insn.flags).collect();
        assert_eq!(
            flags,
            [
                Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(5), false, 8)),
                Flags::Changed,
                Flags::Changed,
                Flags::Kept,
            ]
        );
        // ASM: subs x0, x1, #5, tst w0, #1, ands x0, x1, x2, tst x1, x1, fcmp s0, s1, ccmp x1, x9, #0, ne,
        // adds x0, x0, x1, mov w0, w1, bl +0
        let bytes: Vec<u8> = [
            0xf100_1420u32,
            0x7200_001f,
            0xea02_0020,
            0xea01_003f,
            0x1e21_2000,
            0xfa49_1020,
            0xab01_0000,
            0x2a01_03e0,
            0x9400_0000,
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
        let code = arm64_code(&bytes, AT);
        assert_eq!(
            code[0].op,
            Op::Add {
                dst: Reg(0),
                src: Reg(1),
                imm: -5
            }
        );
        let flags: Vec<Flags> = code.iter().map(|insn| insn.flags).collect();
        assert_eq!(
            flags,
            [
                Flags::Compared(compared(Operand::Reg(Reg(1)), Operand::Imm(5), false, 8)),
                Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(1), true, 4)),
                Flags::Compared(compared(Operand::Reg(Reg(1)), Operand::Reg(Reg(2)), true, 8)),
                Flags::Compared(compared(Operand::Reg(Reg(1)), Operand::Imm(0), false, 8)),
                Flags::Float(compared(Operand::Reg(Reg(32)), Operand::Reg(Reg(33)), false, 4)),
                Flags::Conditional(
                    compared(Operand::Reg(Reg(1)), Operand::Reg(Reg(9)), false, 8),
                    Cond::NotEqual
                ),
                Flags::Changed,
                Flags::Kept,
                Flags::Changed,
            ]
        );
    }

    #[test]
    fn multiplies_shifts_and_scaled_indexes_decode_on_both_isas() {
        // ASM: imul rax, rcx, 0x38, imul rax, rdx, shl rcx, 4, lea rax, [rcx+rdx*8+0x10], add rax, rcx
        let ops = x86(&[
            0x48, 0x6b, 0xc1, 0x38, 0x48, 0x0f, 0xaf, 0xc2, 0x48, 0xc1, 0xe1, 0x04, 0x48, 0x8d, 0x44, 0xd1, 0x10, 0x48,
            0x01, 0xc8,
        ]);
        assert_eq!(
            ops,
            [
                Op::Multiply {
                    dst: Reg(0),
                    src: Operand::Reg(Reg(1)),
                    by: Operand::Imm(0x38),
                    plus: None,
                    size: 8
                },
                Op::Multiply {
                    dst: Reg(0),
                    src: Operand::Reg(Reg(0)),
                    by: Operand::Reg(Reg(2)),
                    plus: None,
                    size: 8
                },
                Op::ShiftLeft {
                    dst: Reg(1),
                    src: Reg(1),
                    by: 4,
                    size: 8
                },
                Op::Index {
                    dst: Reg(0),
                    base: Some(Reg(1)),
                    index: Reg(2),
                    shift: 3,
                    offset: 0x10
                },
                Op::Index {
                    dst: Reg(0),
                    base: Some(Reg(0)),
                    index: Reg(1),
                    shift: 0,
                    offset: 0
                },
            ]
        );
        // ASM: mul x0, x1, x2, madd x0, x1, x2, x3, lsl x0, x1, #4, lsl w0, w1, #3, add x0, x1, x2, lsl #3,
        // add x0, sp, x1
        let ops = arm64(&[
            0x9b02_7c20,
            0x9b02_0c20,
            0xd37c_ec20,
            0x531d_7020,
            0x8b02_0c20,
            0x8b21_63e0,
        ]);
        assert_eq!(
            ops,
            [
                Op::Multiply {
                    dst: Reg(0),
                    src: Operand::Reg(Reg(1)),
                    by: Operand::Reg(Reg(2)),
                    plus: None,
                    size: 8
                },
                Op::Multiply {
                    dst: Reg(0),
                    src: Operand::Reg(Reg(1)),
                    by: Operand::Reg(Reg(2)),
                    plus: Some(Reg(3)),
                    size: 8
                },
                Op::ShiftLeft {
                    dst: Reg(0),
                    src: Reg(1),
                    by: 4,
                    size: 8
                },
                Op::ShiftLeft {
                    dst: Reg(0),
                    src: Reg(1),
                    by: 3,
                    size: 4
                },
                Op::Index {
                    dst: Reg(0),
                    base: Some(Reg(1)),
                    index: Reg(2),
                    shift: 3,
                    offset: 0
                },
                Op::Index {
                    dst: Reg(0),
                    base: Some(Reg::SP),
                    index: Reg(1),
                    shift: 0,
                    offset: 0
                },
            ]
        );
    }

    #[test]
    fn x86_multiplies_of_memory_decode_with_the_memory_operand() {
        // ASM: imul r9, [rdx+0x10], 0x210, imul eax, [rcx+8]
        let ops = x86(&[0x4c, 0x69, 0x4a, 0x10, 0x10, 0x02, 0x00, 0x00, 0x0f, 0xaf, 0x41, 0x08]);
        assert_eq!(
            ops,
            [
                Op::Multiply {
                    dst: Reg(9),
                    src: Operand::Mem(Mem::at(Reg(2), 0x10)),
                    by: Operand::Imm(0x210),
                    plus: None,
                    size: 8
                },
                Op::Multiply {
                    dst: Reg(0),
                    src: Operand::Reg(Reg(0)),
                    by: Operand::Mem(Mem::at(Reg(1), 8)),
                    plus: None,
                    size: 4
                },
            ]
        );
    }

    #[test]
    fn arm64_long_multiplies_decode_to_a_multiply_into_eight_bytes() {
        // ASM: umaddl x0, w8, w9, x10, smull x1, w2, w3, umull x4, w5, w6, smaddl x7, w8, w9, x10,
        // umsubl x0, w8, w9, x10, umulh x0, x1, x2
        let code = arm64_code(
            &[
                0x9ba9_2900u32,
                0x9b23_7c41,
                0x9ba6_7ca4,
                0x9b29_2907,
                0x9ba9_a900,
                0x9bc2_7c20,
            ]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<u8>>(),
            AT,
        );
        let multiply = |dst: u8, src: u8, by: u8, plus: Option<u8>| Op::Multiply {
            dst: Reg(dst),
            src: Operand::Reg(Reg(src)),
            by: Operand::Reg(Reg(by)),
            plus: plus.map(Reg),
            size: 8,
        };
        let ops: Vec<Op> = code.iter().map(|insn| insn.op).collect();
        assert_eq!(
            ops,
            [
                multiply(0, 8, 9, Some(10)),
                multiply(1, 2, 3, None),
                multiply(4, 5, 6, None),
                multiply(7, 8, 9, Some(10)),
                Op::Other,
                Op::Other,
            ]
        );
        assert_eq!(code[0].writes & 0xffff_ffff, Reg(0).bit());
        assert_eq!(
            code[0].reads & !Reg(0).bit(),
            Reg(8).bit() | Reg(9).bit() | Reg(10).bit()
        );
    }

    #[test]
    fn shifts_by_a_register_decode_on_both_isas() {
        let shift = |dst: u8, src: u8, by: u8, size: u8| Op::ShiftLeftBy {
            dst: Reg(dst),
            src: Reg(src),
            by: Reg(by),
            size,
        };
        // ASM: shl rax, cl, shl edx, cl, sar rax, cl
        let ops = x86(&[0x48, 0xd3, 0xe0, 0xd3, 0xe2, 0x48, 0xd3, 0xf8]);
        assert_eq!(ops, [shift(0, 0, 1, 8), shift(2, 2, 1, 4), Op::Other]);
        // ASM: lsl x0, x1, x2, lsl w3, w4, w5, lsr x0, x1, x2
        let ops = arm64(&[0x9ac2_2020, 0x1ac5_2083, 0x9ac2_2420]);
        assert_eq!(ops, [shift(0, 1, 2, 8), shift(3, 4, 5, 4), Op::Other]);
    }

    #[test]
    fn and_immediates_decode_with_their_flags_on_both_isas() {
        let and = |dst: Reg, src: Reg, imm: u64, size: u8| Op::And { dst, src, imm, size };
        // ASM: and rax, 0xff, and ecx, -16, and al, 1, test rcx, 0x40, and qword ptr [rcx], 1
        let code = x86_code(
            &[
                0x48, 0x25, 0xff, 0x00, 0x00, 0x00, 0x83, 0xe1, 0xf0, 0x24, 0x01, 0x48, 0xf7, 0xc1, 0x40, 0x00, 0x00,
                0x00, 0x48, 0x83, 0x21, 0x01,
            ],
            AT,
        );
        let seen: Vec<(Op, Flags)> = code.iter().map(|insn| (insn.op, insn.flags)).collect();
        assert_eq!(
            seen,
            [
                (
                    and(Reg(0), Reg(0), 0xff, 8),
                    Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(0xff), true, 8))
                ),
                (
                    and(Reg(1), Reg(1), 0xffff_fff0, 4),
                    Flags::Compared(compared(Operand::Reg(Reg(1)), Operand::Imm(-16), true, 4))
                ),
                (
                    Op::Other,
                    Flags::Compared(compared(Operand::Reg(Reg(0)), Operand::Imm(1), true, 1))
                ),
                (
                    Op::Compare {
                        lhs: Operand::Reg(Reg(1)),
                        rhs: Operand::Imm(0x40)
                    },
                    Flags::Compared(compared(Operand::Reg(Reg(1)), Operand::Imm(0x40), true, 8))
                ),
                (
                    Op::Other,
                    Flags::Compared(compared(Operand::Mem(Mem::at(Reg(1), 0)), Operand::Imm(1), true, 8))
                ),
            ]
        );
        // ASM: and x0, x1, #0xff, and w2, w3, #0xfffffff0, ands x4, x5, #7, tst w6, #0x80, and sp, x9, #-16
        let code = arm64_code(
            &[0x9240_1c20u32, 0x121c_6c62, 0xf240_08a4, 0x7219_00df, 0x927c_ed3f]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<u8>>(),
            AT,
        );
        let seen: Vec<(Op, Flags, u64)> = code
            .iter()
            .map(|insn| (insn.op, insn.flags, insn.writes & 0xffff_ffff))
            .collect();
        assert_eq!(
            seen,
            [
                (and(Reg(0), Reg(1), 0xff, 8), Flags::Kept, Reg(0).bit()),
                (and(Reg(2), Reg(3), 0xffff_fff0, 4), Flags::Kept, Reg(2).bit()),
                (
                    and(Reg(4), Reg(5), 7, 8),
                    Flags::Compared(compared(Operand::Reg(Reg(5)), Operand::Imm(7), true, 8)),
                    Reg(4).bit()
                ),
                (
                    and(Reg::ZERO, Reg(6), 0x80, 4),
                    Flags::Compared(compared(Operand::Reg(Reg(6)), Operand::Imm(0x80), true, 4)),
                    0
                ),
                (and(Reg::SP, Reg(9), !0xf, 8), Flags::Kept, Reg::SP.bit()),
            ]
        );
    }

    #[test]
    fn selects_and_sets_decode_on_both_isas() {
        // ASM: sete al, cmovne rax, rcx
        let code = x86_code(&[0x0f, 0x94, 0xc0, 0x48, 0x0f, 0x45, 0xc1], AT);
        let seen: Vec<(Op, Option<Condition>)> = code.iter().map(|insn| (insn.op, insn.condition)).collect();
        assert_eq!(
            seen,
            [
                (
                    Op::Select {
                        dst: Reg(0),
                        yes: Operand::Imm(1),
                        no: Operand::Imm(0)
                    },
                    Some(Condition::Flags(Cond::Equal))
                ),
                (
                    Op::Select {
                        dst: Reg(0),
                        yes: Operand::Reg(Reg(1)),
                        no: Operand::Reg(Reg(0))
                    },
                    Some(Condition::Flags(Cond::NotEqual))
                ),
            ]
        );
        // ASM: cset w0, eq, csel x0, x1, x2, lo, csinc x0, x1, xzr, eq
        let bytes: Vec<u8> = [0x1a9f_17e0u32, 0x9a82_3020, 0x9a9f_0420]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let code = arm64_code(&bytes, AT);
        let seen: Vec<(Op, Option<Condition>)> = code.iter().map(|insn| (insn.op, insn.condition)).collect();
        assert_eq!(
            seen,
            [
                (
                    Op::Select {
                        dst: Reg(0),
                        yes: Operand::Imm(1),
                        no: Operand::Imm(0)
                    },
                    Some(Condition::Flags(Cond::Equal))
                ),
                (
                    Op::Select {
                        dst: Reg(0),
                        yes: Operand::Reg(Reg(1)),
                        no: Operand::Reg(Reg(2))
                    },
                    Some(Condition::Flags(Cond::Below))
                ),
                (
                    Op::Select {
                        dst: Reg(0),
                        yes: Operand::Reg(Reg(1)),
                        no: Operand::Imm(1)
                    },
                    Some(Condition::Flags(Cond::Equal))
                ),
            ]
        );
    }

    #[test]
    fn movk_decodes_to_an_insert_of_its_half_word() {
        // ASM: mov x0, #0x123400000000, movk x0, #0x100, lsl #48, movk w8, #1, lsl #16
        let ops = arm64(&[0xd2c2_4680, 0xf2e0_2000, 0x72a0_0028]);
        assert_eq!(
            ops,
            [
                Op::Immediate {
                    dst: Reg(0),
                    value: 0x1234_0000_0000
                },
                Op::Insert {
                    dst: Reg(0),
                    value: 0x100,
                    shift: 48,
                    size: 8
                },
                Op::Insert {
                    dst: Reg(8),
                    value: 1,
                    shift: 16,
                    size: 4
                },
            ]
        );
    }

    #[test]
    fn x86_rep_movs_decodes_to_a_copy_of_its_element_size() {
        // ASM: rep movsb, rep movsq, movsb, rep stosb
        let code = x86_code(&[0xf3, 0xa4, 0xf3, 0x48, 0xa5, 0xa4, 0xf3, 0xaa], AT);
        let copy = |size| Op::Copy {
            dst: Reg(7),
            src: Reg(6),
            count: Reg(1),
            size,
        };
        let ops: Vec<Op> = code.iter().map(|insn| insn.op).collect();
        assert_eq!(ops, [copy(1), copy(8), Op::Other, Op::Other]);
        let pointers = Reg(1).bit() | Reg(6).bit() | Reg(7).bit();
        assert_eq!(code[0].writes & pointers, pointers);
        assert_eq!(code[0].reads & pointers, pointers);
    }

    #[test]
    fn indexed_loads_decode_with_their_scale_and_sign_on_both_isas() {
        let indexed = |dst, base, index, shift, offset, size, signed| Op::LoadIndexed {
            dst: Reg(dst),
            base: Some(Reg(base)),
            index: Reg(index),
            shift,
            offset,
            size,
            signed,
        };
        // ASM: movsxd rax, dword [rcx+rdx*4], movzx eax, byte [rcx+rdx], mov eax, [rcx+rdx*4+0x10]
        let ops = x86(&[0x48, 0x63, 0x04, 0x91, 0x0f, 0xb6, 0x04, 0x11, 0x8b, 0x44, 0x91, 0x10]);
        assert_eq!(
            ops,
            [
                indexed(0, 1, 2, 2, 0, 4, true),
                indexed(0, 1, 2, 0, 0, 1, false),
                indexed(0, 1, 2, 2, 0x10, 4, false),
            ]
        );
        // ASM: ldrsw x9, [x8, x9, lsl #2], ldrb w10, [x9, x8], ldrh w10, [x9, x8, lsl #1]
        let ops = arm64(&[0xb8a9_7909, 0x3868_692a, 0x7868_792a]);
        assert_eq!(
            ops,
            [
                indexed(9, 8, 9, 2, 0, 4, true),
                indexed(10, 9, 8, 0, 0, 1, false),
                indexed(10, 9, 8, 1, 0, 2, false),
            ]
        );
    }

    #[test]
    fn float_compares_and_immediates_decode_on_both_isas() {
        let float = |lhs, rhs, size| {
            Flags::Float(Compared {
                lhs,
                rhs,
                and: false,
                size,
            })
        };
        // ASM: ucomiss xmm1, [rip+0x10], comisd xmm0, xmm2
        let code = x86_code(&[0x0f, 0x2e, 0x0d, 0x10, 0x00, 0x00, 0x00, 0x66, 0x0f, 0x2f, 0xc2], AT);
        let flags: Vec<Flags> = code.iter().map(|insn| insn.flags).collect();
        let pool = Mem {
            base: None,
            offset: (AT + 7 + 0x10) as i64,
            mode: Addressing::Offset,
        };
        assert_eq!(
            flags,
            [
                float(Operand::Reg(Reg(33)), Operand::Mem(pool), 4),
                float(Operand::Reg(Reg(32)), Operand::Reg(Reg(34)), 8),
            ]
        );
        // ASM: fcmp s1, s0, fcmp d3, #0.0, fmov s0, #1.0, fmov d1, #-2.5, fmov s2, w8, fmov x9, d1
        let bytes: Vec<u8> = [
            0x1e20_2020u32,
            0x1e60_2068,
            0x1e2e_1000,
            0x1e70_9001,
            0x1e27_0102,
            0x9e66_0029,
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
        let code = arm64_code(&bytes, AT);
        assert_eq!(
            [code[0].flags, code[1].flags],
            [
                float(Operand::Reg(Reg(33)), Operand::Reg(Reg(32)), 4),
                float(Operand::Reg(Reg(35)), Operand::Imm(0), 8),
            ]
        );
        let ops: Vec<Op> = code[2..].iter().map(|insn| insn.op).collect();
        assert_eq!(
            ops,
            [
                Op::Immediate {
                    dst: Reg(32),
                    value: 1.0f32.to_bits().into()
                },
                Op::Immediate {
                    dst: Reg(33),
                    value: (-2.5f64).to_bits()
                },
                Op::Move {
                    dst: Reg(34),
                    src: Reg(8)
                },
                Op::Move {
                    dst: Reg(9),
                    src: Reg(33)
                },
            ]
        );
    }

    #[test]
    fn atomic_accesses_name_their_memory_on_both_isas() {
        // ASM: ldar w8, [x0], stlxr w9, x1, [x2]
        let code = arm64_code(&[0x08, 0xfc, 0xdf, 0x88, 0x41, 0xfc, 0x09, 0xc8], AT);
        assert_eq!(code[0].op, Op::Other);
        assert_eq!(code[0].mem, Some(Mem::at(Reg(0), 0)));
        assert_eq!(code[1].mem, Some(Mem::at(Reg(2), 0)));
        // ASM: lock xadd [rcx+8], eax
        let code = x86_code(&[0xf0, 0x0f, 0xc1, 0x41, 0x08], AT);
        assert_eq!(code[0].mem, Some(Mem::at(Reg(1), 8)));
    }
}
