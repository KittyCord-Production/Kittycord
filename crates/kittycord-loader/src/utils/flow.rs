use std::collections::BTreeMap;
use std::ops::ControlFlow;

use crate::utils::arguments::{self, Abi};
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Compared, Cond, Condition, Flags, Insn, Mem, Op, Operand, Reg, Target};

/// What a register or stack slot holds at some point of a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Unknown,
    /// The function's own argument N, as it came in.
    Argument(u8),
    Constant(u64),
    /// An address in the image.
    Address(usize),
    /// The address of the stack pointer at entry plus this offset.
    Stack(i64),
    /// The value stored at this image address.
    Static(usize),
    Loaded {
        from: Holder,
        offset: i64,
        size: u8,
    },
    /// What a call returned, with the callee when it is known.
    Returned(Option<usize>),
    /// The hidden pointer to where the function writes its return value, in a walk that knows it has one.
    Output,
    /// What a call returned in its second return register, rdx or x1.
    SecondReturned(Option<usize>),
    /// A pointer `offset` bytes past what `from` holds.
    Offset {
        from: Holder,
        offset: i64,
    },
}

/// The pointer a value was loaded through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Argument(u8),
    Returned(Option<usize>),
    Output,
    SecondReturned(Option<usize>),
    /// Whatever this register held when nothing better is known.
    Register(Reg),
    Stack,
    Loaded {
        from: Root,
        offset: i64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Argument(u8),
    Returned(Option<usize>),
    Output,
    SecondReturned(Option<usize>),
    Register(Reg),
    Stack,
}

impl From<Root> for Holder {
    fn from(root: Root) -> Holder {
        match root {
            Root::Argument(n) => Holder::Argument(n),
            Root::Returned(callee) => Holder::Returned(callee),
            Root::Output => Holder::Output,
            Root::SecondReturned(callee) => Holder::SecondReturned(callee),
            Root::Register(reg) => Holder::Register(reg),
            Root::Stack => Holder::Stack,
        }
    }
}

/// What a conditional branch or select tests, see `ops::Compared` and `ops::Cond`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Test {
    pub lhs: Value,
    pub rhs: Value,
    pub and: bool,
    pub size: u8,
    pub cond: Cond,
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    regs: [Value; Reg::COUNT],
    slots: BTreeMap<i64, Value>,
    abi: Abi,
    flags: Option<Compared<Value>>,
    float: bool,
}

// Arguments past the registers sit in 8 byte slots above the return address, after the 32 byte home area on
// Win64. Apple's arm64 ABI packs smaller ones, which this does not follow.
const STACK_ARGUMENTS: usize = 8;

const OUTLINED_LENGTH: usize = 16;
const OUTLINED_DEPTH: u8 = 2;

fn stack_arguments(abi: Abi) -> i64 {
    match abi {
        Abi::Win64 => 0x20,
        Abi::SysV | Abi::Arm64 => 0,
    }
}

fn entry_slots(abi: Abi, first: usize) -> BTreeMap<i64, Value> {
    let returns = if abi == Abi::Arm64 { 0 } else { 8 };
    (0..STACK_ARGUMENTS)
        .map(|k| {
            let at = returns + stack_arguments(abi) + 8 * k as i64;
            (at, Value::Argument((first + k) as u8))
        })
        .collect()
}

pub fn argument_registers(abi: Abi) -> &'static [Reg] {
    match abi {
        Abi::Win64 => &[Reg(1), Reg(2), Reg(8), Reg(9)],
        Abi::SysV => &[Reg(7), Reg(6), Reg(2), Reg(1), Reg(8), Reg(9)],
        Abi::Arm64 => &[Reg(0), Reg(1), Reg(2), Reg(3), Reg(4), Reg(5), Reg(6), Reg(7)],
    }
}

/// The register that carries the hidden return value pointer: argument 0 on x86-64, x8 on arm64.
pub fn output_register(abi: Abi) -> Reg {
    match abi {
        Abi::Win64 | Abi::SysV => argument_registers(abi)[0],
        Abi::Arm64 => Reg(8),
    }
}

/// The frame pointer: rbp on x86-64, x29 on arm64.
pub fn frame_register(abi: Abi) -> Reg {
    match abi {
        Abi::Win64 | Abi::SysV => Reg(5),
        Abi::Arm64 => Reg(29),
    }
}

fn preserved(abi: Abi) -> u64 {
    let range = |from: u8, to: u8| (from..=to).fold(0u64, |mask, reg| mask | Reg(reg).bit());
    Reg::SP.bit()
        | match abi {
            Abi::Win64 => range(3, 3) | range(5, 7) | range(12, 15) | range(38, 47),
            Abi::SysV => range(3, 3) | range(5, 5) | range(12, 15),
            Abi::Arm64 => range(19, 29) | range(40, 47),
        }
}

impl State {
    pub fn entry(abi: Abi) -> State {
        let mut regs = [Value::Unknown; Reg::COUNT];
        for (n, reg) in argument_registers(abi).iter().enumerate() {
            regs[reg.0 as usize] = Value::Argument(n as u8);
        }
        regs[Reg::SP.0 as usize] = Value::Stack(0);
        State {
            regs,
            slots: entry_slots(abi, argument_registers(abi).len()),
            abi,
            flags: None,
            float: false,
        }
    }

    /// The entry state of a function that returns through a hidden pointer. Its arguments are numbered without
    /// that pointer, which is `Value::Output`.
    pub fn entry_with_output(abi: Abi) -> State {
        let mut regs = [Value::Unknown; Reg::COUNT];
        let output = output_register(abi);
        let arguments = argument_registers(abi).iter().filter(|&&reg| reg != output);
        let slots = entry_slots(abi, arguments.clone().count());
        for (n, reg) in arguments.enumerate() {
            regs[reg.0 as usize] = Value::Argument(n as u8);
        }
        regs[output.0 as usize] = Value::Output;
        regs[Reg::SP.0 as usize] = Value::Stack(0);
        State {
            regs,
            slots,
            abi,
            flags: None,
            float: false,
        }
    }

    pub fn value(&self, reg: Reg) -> Value {
        if reg == Reg::ZERO {
            return Value::Constant(0);
        }
        self.regs[reg.0 as usize]
    }

    /// The value in the register or stack slot that carries argument `n` of a call made here.
    pub fn argument(&self, n: usize) -> Value {
        let registers = argument_registers(self.abi);
        if let Some(&reg) = registers.get(n) {
            return self.value(reg);
        }
        let Value::Stack(sp) = self.value(Reg::SP) else {
            return Value::Unknown;
        };
        let at = sp + stack_arguments(self.abi) + 8 * (n - registers.len()) as i64;
        self.slots.get(&at).copied().unwrap_or(Value::Unknown)
    }

    /// What a conditional branch or select tests, with the values it compares. None after a float compare, see
    /// `float_test`.
    pub fn test(&self, insn: &Insn) -> Option<Test> {
        let (compared, cond) = match insn.condition? {
            Condition::Flags(_) if self.float => return None,
            Condition::Flags(cond) => (self.flags?, cond),
            Condition::Compared(compared, cond) => (self.compared(compared), cond),
        };
        Some(Test {
            lhs: compared.lhs,
            rhs: compared.rhs,
            and: compared.and,
            size: compared.size,
            cond,
        })
    }

    /// What a conditional branch or select on the flags of a float compare tests. Its condition is named for the
    /// ordered result it takes, the same on both ISAs: x86 `jae` and arm64 `b.ge` or `b.pl` are all
    /// `GreaterOrEqual`, unordered is `Parity`. Whether an unordered result also takes it is not kept.
    pub fn float_test(&self, insn: &Insn) -> Option<Test> {
        let Some(Condition::Flags(cond)) = insn.condition else {
            return None;
        };
        let compared = self.flags.filter(|_| self.float)?;
        let cond = match (self.abi, cond) {
            (_, Cond::Above) | (Abi::Arm64, Cond::Greater) => Cond::Greater,
            (_, Cond::AboveOrEqual) | (Abi::Arm64, Cond::GreaterOrEqual | Cond::NotNegative) => Cond::GreaterOrEqual,
            (_, Cond::Below) | (Abi::Arm64, Cond::Less | Cond::Negative) => Cond::Less,
            (_, Cond::BelowOrEqual) | (Abi::Arm64, Cond::LessOrEqual) => Cond::LessOrEqual,
            (Abi::Arm64, Cond::Overflow) => Cond::Parity,
            (Abi::Arm64, Cond::NoOverflow) => Cond::NoParity,
            (_, cond) => cond,
        };
        Some(Test {
            lhs: compared.lhs,
            rhs: compared.rhs,
            and: compared.and,
            size: compared.size,
            cond,
        })
    }

    fn compared(&self, compared: Compared) -> Compared<Value> {
        let value = |operand| match operand {
            Operand::Mem(mem) => self.load(mem, 0, compared.size),
            operand => self.operand(operand),
        };
        Compared {
            lhs: value(compared.lhs),
            rhs: value(compared.rhs),
            and: compared.and,
            size: compared.size,
        }
    }

    /// The 8 bytes `pointer` points to, when it is on the stack or in the image.
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pub fn pointee(&self, pointer: Value) -> Value {
        match pointer {
            Value::Stack(at) => self.slots.get(&at).copied().unwrap_or(Value::Unknown),
            Value::Address(at) => Value::Static(at),
            _ => Value::Unknown,
        }
    }

    pub fn operand(&self, operand: Operand) -> Value {
        match operand {
            Operand::Reg(reg) => self.value(reg),
            Operand::Imm(imm) => Value::Constant(imm as u64),
            Operand::Mem(mem) => self.load(mem, 0, 8),
        }
    }

    /// The address `mem` accesses, `extra` bytes on.
    pub fn address(&self, mem: Mem, extra: i64) -> Value {
        let offset = mem.accessed() + extra;
        match mem.base {
            None => Value::Address(offset as usize),
            Some(base) => offset_by(self.value(base), offset),
        }
    }

    /// The value a load of `mem` reads, `extra` bytes on.
    pub fn load(&self, mem: Mem, extra: i64, size: u8) -> Value {
        let offset = mem.accessed() + extra;
        let Some(base) = mem.base else {
            return Value::Static(offset as usize);
        };
        let from = match self.value(base) {
            Value::Stack(at) => {
                return self.slots.get(&(at + offset)).copied().unwrap_or(Value::Loaded {
                    from: Holder::Stack,
                    offset: at + offset,
                    size,
                });
            }
            Value::Address(at) => return Value::Static(at.wrapping_add(offset as usize)),
            Value::Offset { from, offset: by } => {
                return Value::Loaded {
                    from,
                    offset: offset.wrapping_add(by),
                    size,
                };
            }
            value => holder(value).unwrap_or(Holder::Register(base)),
        };
        Value::Loaded { from, offset, size }
    }

    fn merge(&mut self, other: &State) {
        for (mine, theirs) in self.regs.iter_mut().zip(other.regs.iter()) {
            if mine != theirs {
                *mine = Value::Unknown;
            }
        }
        self.slots.retain(|at, value| other.slots.get(at) == Some(value));
        if self.flags != other.flags || self.float != other.float {
            self.flags = None;
        }
    }

    /// Applies `insn`. A `bl` to an outlined run, see `outlined`, applies the run instead of clobbering the
    /// caller-saved registers.
    pub fn step(&mut self, image: &Image, insn: &Insn) {
        match outlined(image, insn, OUTLINED_DEPTH) {
            Some(run) => run.iter().for_each(|inner| self.apply(image, inner)),
            None => self.apply(image, insn),
        }
    }

    fn apply(&mut self, image: &Image, insn: &Insn) {
        let (flags, float) = match insn.flags {
            Flags::Kept => (self.flags, self.float),
            Flags::Compared(compared) => (Some(self.compared(compared)), false),
            Flags::Float(compared) => (Some(self.compared(compared)), true),
            Flags::Conditional(..) | Flags::Changed => (None, false),
        };
        let mut set: Vec<(Reg, Value)> = Vec::new();
        let written_back = |state: &State, mem: Mem| match (mem.mode, mem.base) {
            (ops::Addressing::PreIndex | ops::Addressing::PostIndex, Some(base)) => {
                Some((base, offset_by(state.value(base), mem.offset)))
            }
            _ => None,
        };
        match insn.op {
            Op::Load { dst, pair, mem, size } => {
                set.push((dst, self.load(mem, 0, size)));
                set.extend(pair.map(|pair| (pair, self.load(mem, i64::from(size), size))));
                set.extend(written_back(self, mem));
            }
            Op::Store { src, pair, mem, size } => {
                if let Value::Stack(at) = self.address(mem, 0) {
                    let value = self.operand(src);
                    self.slots.insert(at, value);
                    if let Some(pair) = pair {
                        let value = self.value(pair);
                        self.slots.insert(at + i64::from(size), value);
                    }
                }
                set.extend(written_back(self, mem));
            }
            Op::Address { dst, target } | Op::Page { dst, page: target } => set.push((dst, Value::Address(target))),
            Op::Add { dst, src, imm } => set.push((dst, offset_by(self.value(src), imm))),
            Op::Sub {
                dst,
                src,
                amount,
                shift,
            } => {
                let value = match self.value(amount) {
                    Value::Constant(amount) => amount.checked_shl(u32::from(shift)).map_or(Value::Unknown, |amount| {
                        offset_by(self.value(src), (amount as i64).wrapping_neg())
                    }),
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::Move { dst, src } => set.push((dst, self.value(src))),
            Op::Immediate { dst, value } => set.push((dst, Value::Constant(value))),
            Op::Multiply {
                dst,
                src,
                by,
                plus,
                size,
            } => {
                let plus = plus.map_or(Value::Constant(0), |plus| self.value(plus));
                let src = match src {
                    Operand::Mem(mem) => self.load(mem, 0, size),
                    src => self.operand(src),
                };
                let value = match (src, self.operand(by), plus) {
                    (Value::Constant(src), Value::Constant(by), Value::Constant(plus)) => {
                        Value::Constant(truncated(src.wrapping_mul(by).wrapping_add(plus), size))
                    }
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::ShiftLeft { dst, src, by, size } => {
                let value = match self.value(src) {
                    Value::Constant(src) => Value::Constant(truncated(src << (by & 63), size)),
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::ShiftLeftBy { dst, src, by, size } => {
                let value = match (self.value(src), self.value(by)) {
                    (Value::Constant(src), Value::Constant(by)) => {
                        Value::Constant(truncated(src << (by & (u64::from(size) * 8 - 1)), size))
                    }
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::Index {
                dst,
                base,
                index,
                shift,
                offset,
            } => {
                let base = base.map_or(Value::Constant(0), |base| self.value(base));
                let value = match (base, self.value(index)) {
                    (base, Value::Constant(index)) => {
                        offset_by(base, ((index << (shift & 63)) as i64).wrapping_add(offset))
                    }
                    (Value::Constant(base), index) if shift == 0 => {
                        offset_by(index, (base as i64).wrapping_add(offset))
                    }
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::And { dst, src, imm, size } => {
                let value = match self.value(src) {
                    Value::Constant(src) => Value::Constant(truncated(src & imm, size)),
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::Select { dst, yes, no } => {
                let (yes, no) = (self.operand(yes), self.operand(no));
                set.push((dst, if yes == no { yes } else { Value::Unknown }));
            }
            Op::Insert {
                dst,
                value,
                shift,
                size,
            } => {
                let inserted = match self.value(dst) {
                    Value::Constant(old) => {
                        let mask = 0xffff << shift;
                        Value::Constant(truncated(old & !mask | u64::from(value) << shift, size))
                    }
                    _ => Value::Unknown,
                };
                set.push((dst, inserted));
            }
            Op::Call(target) => {
                let callee = match target {
                    Target::Direct(at) => Some(at),
                    Target::Slot(slot) => image.slot(slot, Slots::InImage),
                    Target::Register(reg) => match self.value(reg) {
                        Value::Address(at) => Some(at),
                        _ => None,
                    },
                    Target::Memory(_) => None,
                };
                let kept = preserved(self.abi);
                for (reg, value) in self.regs.iter_mut().enumerate() {
                    if kept & Reg(reg as u8).bit() == 0 && reg != Reg::ZERO.0 as usize {
                        *value = Value::Unknown;
                    }
                }
                if let Value::Stack(sp) = self.value(Reg::SP) {
                    self.slots.retain(|&at, _| at >= sp);
                }
                set.push((Reg(0), Value::Returned(callee)));
                let second = match self.abi {
                    Abi::Win64 | Abi::SysV => Reg(2),
                    Abi::Arm64 => Reg(1),
                };
                set.push((second, Value::SecondReturned(callee)));
            }
            Op::Copy { dst, src, count, size } => {
                if let (Value::Stack(to), Value::Constant(count)) = (self.value(dst), self.value(count)) {
                    let length = count.saturating_mul(u64::from(size)).min(i64::MAX as u64) as i64;
                    let copied: Vec<(i64, Value)> = match self.value(src) {
                        Value::Stack(from) => self
                            .slots
                            .range(from..from.saturating_add(length))
                            .map(|(&at, &value)| (at - from + to, value))
                            .collect(),
                        _ => Vec::new(),
                    };
                    self.slots.retain(|&at, _| at < to || at >= to.saturating_add(length));
                    self.slots.extend(copied);
                }
            }
            Op::LoadIndexed {
                dst,
                base,
                index,
                shift,
                offset,
                size,
                ..
            } => {
                let value = match self.value(index) {
                    Value::Constant(index) => self.load(
                        Mem {
                            base,
                            offset: offset.wrapping_add((index << (shift & 63)) as i64),
                            mode: ops::Addressing::Offset,
                        },
                        0,
                        size,
                    ),
                    _ => Value::Unknown,
                };
                set.push((dst, value));
            }
            Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap | Op::Compare { .. } | Op::Other => {}
        }
        for (reg, value) in self.regs.iter_mut().enumerate() {
            if insn.writes & Reg(reg as u8).bit() != 0 {
                *value = Value::Unknown;
            }
        }
        for (reg, value) in set {
            if reg != Reg::ZERO {
                self.regs[reg.0 as usize] = value;
            }
        }
        self.flags = flags;
        self.float = float;
    }
}

/// The instructions an arm64 `bl` runs when its callee is a short straight run that ends in `ret` or a tail `b`,
/// as the machine outliner leaves: register moves, constants, loads and stores on the caller's frame. A tail `b`
/// becomes a call, or the run it reaches when that is one too.
fn outlined(image: &Image, insn: &Insn, depth: u8) -> Option<Vec<Insn>> {
    let Op::Call(Target::Direct(at)) = insn.op else {
        return None;
    };
    if depth == 0 || !image.arm64 {
        return None;
    }
    let mut run = ops::code(image, at, (at + 4 * OUTLINED_LENGTH).min(image.base + image.size));
    let end = run.iter().position(|inner| {
        inner.writes & Reg(30).bit() != 0
            || matches!(
                inner.op,
                Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap
            )
    })?;
    match run[end].op {
        Op::Return if run[end].reads == Reg(30).bit() => run.truncate(end),
        Op::Jump(Target::Direct(tail)) => {
            run[end].op = Op::Call(Target::Direct(tail));
            run[end].flags = Flags::Changed;
            run.truncate(end + 1);
            if let Some(further) = outlined(image, &run[end], depth - 1) {
                run.pop();
                run.extend(further);
            }
        }
        _ => return None,
    }
    Some(run)
}

fn offset_by(value: Value, by: i64) -> Value {
    let from = match value {
        Value::Stack(at) => return Value::Stack(at.wrapping_add(by)),
        Value::Address(at) => return Value::Address(at.wrapping_add(by as usize)),
        Value::Constant(constant) => return Value::Constant(constant.wrapping_add(by as u64)),
        _ if by == 0 => return value,
        Value::Offset { from, offset } => {
            return Value::Offset {
                from,
                offset: offset.wrapping_add(by),
            };
        }
        value => match holder(value) {
            Some(from) => from,
            None => return Value::Unknown,
        },
    };
    Value::Offset { from, offset: by }
}

fn holder(value: Value) -> Option<Holder> {
    Some(match value {
        Value::Argument(n) => Holder::Argument(n),
        Value::Returned(callee) => Holder::Returned(callee),
        Value::SecondReturned(callee) => Holder::SecondReturned(callee),
        Value::Output => Holder::Output,
        Value::Loaded { from, offset, size: 8 } => Holder::Loaded {
            from: match from {
                Holder::Argument(n) => Root::Argument(n),
                Holder::Returned(callee) => Root::Returned(callee),
                Holder::Output => Root::Output,
                Holder::SecondReturned(callee) => Root::SecondReturned(callee),
                Holder::Register(reg) => Root::Register(reg),
                Holder::Stack => Root::Stack,
                Holder::Loaded { .. } => return None,
            },
            offset,
        },
        _ => return None,
    })
}

fn truncated(value: u64, size: u8) -> u64 {
    match size {
        8 => value,
        size => value & ((1u64 << (8 * size)) - 1),
    }
}

/// Walks `[start, end)` in address order and calls `visit` with each instruction and the state before it.
/// A forward branch carries its state to its target, where it meets the state that falls through. Code
/// that only a return, a jump or a trap precedes and no branch reaches starts from the state after the
/// last call or indirect jump, as an unwind landing pad would. A stack probe call changes nothing.
pub fn walk<T>(
    image: &Image,
    start: usize,
    end: usize,
    visit: impl FnMut(&Insn, &State) -> ControlFlow<T>,
) -> Option<T> {
    walk_funclets(image, Returns::InRegister, (start, end), &[], visit)
}

/// `walk` over a function that returns through a hidden pointer, see `State::entry_with_output`.
pub fn walk_with_output<T>(
    image: &Image,
    start: usize,
    end: usize,
    visit: impl FnMut(&Insn, &State) -> ControlFlow<T>,
) -> Option<T> {
    walk_funclets(image, Returns::ThroughOutput, (start, end), &[], visit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Returns {
    InRegister,
    /// Through a hidden pointer, see `State::entry_with_output`.
    ThroughOutput,
}

/// `walk` over a function and then over its Windows unwind funclets. A funclet gets the establisher frame in
/// argument 1, taken as the stack pointer at the function's first call, and sees the function's stack slots as
/// they were after its last call. Its own stack is not tracked.
pub fn walk_funclets<T>(
    image: &Image,
    returns: Returns,
    function: (usize, usize),
    funclets: &[(usize, usize)],
    visit: impl FnMut(&Insn, &State) -> ControlFlow<T>,
) -> Option<T> {
    walk_all(image, returns, function, funclets, false, visit)
}

/// `walk` that also visits the instructions of each outlined run, see `State::step`, right after its `bl` and
/// each with the state before it, so stores the run makes are seen.
pub fn walk_outlined<T>(
    image: &Image,
    returns: Returns,
    start: usize,
    end: usize,
    visit: impl FnMut(&Insn, &State) -> ControlFlow<T>,
) -> Option<T> {
    walk_all(image, returns, (start, end), &[], true, visit)
}

fn walk_all<T>(
    image: &Image,
    returns: Returns,
    function: (usize, usize),
    funclets: &[(usize, usize)],
    through: bool,
    mut visit: impl FnMut(&Insn, &State) -> ControlFlow<T>,
) -> Option<T> {
    let abi = arguments::abi(image).ok()?;
    let probe = arguments::stack_probe(image, abi);
    let mut state = match returns {
        Returns::InRegister => State::entry(abi),
        Returns::ThroughOutput => State::entry_with_output(abi),
    };
    let mut resume = state.clone();
    let mut frame = None;
    for (index, &(start, end)) in std::iter::once(&function).chain(funclets).enumerate() {
        if index > 0 {
            let mut regs = [Value::Unknown; Reg::COUNT];
            regs[argument_registers(abi)[1].0 as usize] = frame.unwrap_or(Value::Unknown);
            state = State {
                regs,
                slots: resume.slots.clone(),
                abi,
                flags: None,
                float: false,
            };
            resume = state.clone();
        }
        let mut pending: BTreeMap<usize, State> = BTreeMap::new();
        let mut reached = true;
        for insn in ops::code(image, start, end) {
            match (pending.remove(&insn.at), reached) {
                (Some(other), true) => state.merge(&other),
                (Some(other), false) => state = other,
                (None, false) => state = resume.clone(),
                (None, true) => {}
            }
            if let ControlFlow::Break(found) = visit(&insn, &state) {
                return Some(found);
            }
            let probes = matches!(insn.op, Op::Call(Target::Direct(at)) if probe(at));
            if index == 0 && frame.is_none() && !probes && matches!(insn.op, Op::Call(_)) {
                frame = Some(state.value(Reg::SP));
            }
            match through.then(|| outlined(image, &insn, OUTLINED_DEPTH)).flatten() {
                Some(run) => {
                    for inner in &run {
                        if let ControlFlow::Break(found) = visit(inner, &state) {
                            return Some(found);
                        }
                        state.apply(image, inner);
                    }
                }
                None if !probes => state.step(image, &insn),
                None => {}
            }
            if let Op::Branch(target) | Op::Jump(Target::Direct(target)) = insn.op
                && target > insn.at
                && target < end
            {
                match pending.get_mut(&target) {
                    Some(waiting) => waiting.merge(&state),
                    None => {
                        pending.insert(target, state.clone());
                    }
                }
            }
            if !probes && matches!(insn.op, Op::Call(_) | Op::Jump(Target::Register(_) | Target::Memory(_))) {
                resume = state.clone();
            }
            reached = !matches!(insn.op, Op::Return | Op::Trap | Op::Jump(_));
        }
    }
    None
}

/// Every address the code in `[start, end)` forms, with where it is formed: an x86 `lea` of a
/// rip-relative address, an arm64 `adr`, or an add to an `adrp` page.
pub fn addresses(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    collect(image, start, end, false)
}

/// `addresses` and every image address the code reads or writes: an x86 rip-relative operand or an arm64 access
/// at an offset from an `adrp` page.
pub fn references(image: &Image, start: usize, end: usize) -> Vec<(usize, usize)> {
    collect(image, start, end, true)
}

fn collect(image: &Image, start: usize, end: usize, accessed: bool) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Address { target, .. } => found.push((insn.at, target)),
            Op::Add { src, imm, .. } => {
                if let Value::Address(page) = state.value(src) {
                    found.push((insn.at, page.wrapping_add(imm as usize)));
                }
            }
            _ => {
                if accessed
                    && let Some(mem) = insn.mem
                    && let Value::Address(at) = state.address(mem, 0)
                {
                    found.push((insn.at, at));
                }
            }
        }
        ControlFlow::Continue(())
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::arm64;

    // ASM: the "MZ" of a PE header, so the image reads as Windows x64.
    const PE: &[u8] = b"MZ";
    const CODE: usize = 0x40;

    fn image(code: &[u8], header: &[u8], arm64: bool) -> (Vec<u8>, Image) {
        let mut memory = vec![0u8; CODE + code.len()];
        memory[..header.len()].copy_from_slice(header);
        memory[CODE..].copy_from_slice(code);
        let mut image = Image::new(memory.as_ptr() as usize, memory.len());
        image.arm64 = arm64;
        (memory, image)
    }

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn states(image: &Image) -> Vec<(Op, State)> {
        let mut seen = Vec::new();
        walk::<()>(image, image.base + CODE, image.base + image.size, |insn, state| {
            seen.push((insn.op, state.clone()));
            ControlFlow::Continue(())
        });
        seen
    }

    #[test]
    fn x86_arguments_follow_moves_and_spills_and_survive_calls_only_in_preserved_registers() {
        // ASM: push rbx, sub rsp, 0x20, mov rbx, rdx, mov [rsp+0x18], r8, call +0, mov rcx, rbx,
        // mov rdx, [rsp+0x18], mov r8, [rbx+0x40], call +0
        let code = [
            0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xd3, 0x4c, 0x89, 0x44, 0x24, 0x18, 0xe8, 0x00, 0x00, 0x00, 0x00,
            0x48, 0x89, 0xd9, 0x48, 0x8b, 0x54, 0x24, 0x18, 0x4c, 0x8b, 0x43, 0x40, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, image) = image(&code, PE, false);
        let seen = states(&image);
        let (_, first) = &seen[4];
        assert_eq!(first.value(Reg::SP), Value::Stack(-0x28));
        assert_eq!(first.argument(0), Value::Argument(0));
        assert_eq!(first.load(Mem::at(Reg::SP, 0x18), 0, 8), Value::Argument(2));
        let (op, last) = seen.last().unwrap();
        assert!(matches!(op, Op::Call(_)));
        assert_eq!(last.argument(0), Value::Argument(1));
        assert_eq!(last.argument(1), Value::Argument(2));
        assert_eq!(
            last.argument(2),
            Value::Loaded {
                from: Holder::Argument(1),
                offset: 0x40,
                size: 8
            }
        );
        assert_eq!(last.argument(3), Value::Unknown);
    }

    #[test]
    fn sysv_arguments_come_in_other_registers() {
        // ASM: mov eax, 7, mov rdi, rsi, call +0
        let code = [
            0xb8, 0x07, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf7, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, image) = image(&code, b"\x7fELF", false);
        let (_, state) = states(&image).pop().unwrap();
        assert_eq!(state.argument(0), Value::Argument(1));
        assert_eq!(state.argument(1), Value::Argument(1));
        assert_eq!(state.value(Reg(0)), Value::Constant(7));
    }

    #[test]
    fn a_push_from_memory_moves_the_stack_and_passes_a_stack_argument() {
        // ASM: push qword [r14], lea rdi, [rsp+0x10], call +0
        let code = [
            0x41, 0xff, 0x36, 0x48, 0x8d, 0x7c, 0x24, 0x10, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, image) = image(&code, b"\x7fELF", false);
        let (_, call) = states(&image).pop().unwrap();
        assert_eq!(call.value(Reg::SP), Value::Stack(-8));
        assert_eq!(call.argument(0), Value::Stack(8));
        assert_eq!(
            call.argument(6),
            Value::Loaded {
                from: Holder::Register(Reg(14)),
                offset: 0,
                size: 8
            }
        );
    }

    #[test]
    fn arm64_arguments_follow_pairs_frames_and_page_addresses() {
        let at = |index: usize| CODE + 4 * index;
        // ASM: stp x29, x30, [sp, #-16]!, mov x19, x1, str x0, [sp, #8], adrp x8, page, add x8, x8, #0x10,
        // ldp x1, x2, [x19, #0x50], ldr x0, [sp, #8], ldr x3, [x8, #8], bl +0
        let page = 0x1000;
        let code = words(&[
            0xa9bf_7bfd,
            0xaa01_03f3,
            0xf900_07e0,
            0,
            arm64::encode_add_imm(8, 8, 0x10).unwrap(),
            0xa945_0a61,
            0xf940_07e0,
            0xf940_0503,
            0x9400_0000,
        ]);
        let (mut memory, image) = image(&code, &[], true);
        let base = memory.as_ptr() as usize;
        let adrp = arm64::encode_adrp(base + at(3), 8, (base + page) & !0xfff).unwrap();
        memory[at(3)..at(4)].copy_from_slice(&adrp.to_le_bytes());
        let (_, state) = states(&image).pop().unwrap();
        let page = (base + page) & !0xfff;
        assert_eq!(state.value(Reg::SP), Value::Stack(-16));
        assert_eq!(state.argument(0), Value::Argument(0));
        assert_eq!(
            state.argument(1),
            Value::Loaded {
                from: Holder::Argument(1),
                offset: 0x50,
                size: 8
            }
        );
        assert_eq!(
            state.argument(2),
            Value::Loaded {
                from: Holder::Argument(1),
                offset: 0x58,
                size: 8
            }
        );
        assert_eq!(state.argument(3), Value::Static(page + 0x18));
        assert_eq!(
            addresses(&image, image.base + CODE, image.base + image.size),
            [(base + at(4), page + 0x10)]
        );
    }

    #[test]
    fn references_add_the_image_addresses_code_reads_and_writes() {
        // ASM: mov rax, [rip+0x20], inc dword [rip+0x30], cmp dword [rip+0x10], 0
        let code = [
            0x48, 0x8b, 0x05, 0x20, 0x00, 0x00, 0x00, 0xff, 0x05, 0x30, 0x00, 0x00, 0x00, 0x83, 0x3d, 0x10, 0x00, 0x00,
            0x00, 0x00,
        ];
        let (_x86_memory, x86) = image(&code, PE, false);
        let at = x86.base + CODE;
        assert_eq!(
            references(&x86, at, x86.base + x86.size),
            [(at, at + 7 + 0x20), (at + 7, at + 13 + 0x30), (at + 13, at + 20 + 0x10)]
        );
        assert!(addresses(&x86, at, x86.base + x86.size).is_empty());
        // ASM: adrp x8, page, ldr x0, [x8, #0x18], str x1, [x8, #0x20]
        let code = words(&[0, 0xf940_0d00, 0xf900_1101]);
        let (mut memory, arm) = image(&code, &[], true);
        let at = arm.base + CODE;
        let page = (arm.base + 0x1000) & !0xfff;
        let adrp = arm64::encode_adrp(at, 8, page).unwrap();
        memory[CODE..CODE + 4].copy_from_slice(&adrp.to_le_bytes());
        assert_eq!(
            references(&arm, at, arm.base + arm.size),
            [(at + 4, page + 0x18), (at + 8, page + 0x20)]
        );
    }

    #[test]
    fn a_branch_target_keeps_only_what_both_paths_agree_on() {
        // ASM: mov w1, #1, mov w2, #2, cbz x0, +12, mov w1, #3, mov w2, #2, ret, bl +0
        let code = words(&[
            0x5280_0021,
            0x5280_0042,
            0xb400_0060,
            0x5280_0061,
            0x5280_0042,
            0xd65f_03c0,
            0x9400_0000,
        ]);
        let (_memory, image) = image(&code, &[], true);
        let seen = states(&image);
        assert_eq!(seen.len(), 7);
        let (_, joined) = &seen[5];
        assert_eq!(joined.value(Reg(1)), Value::Unknown);
        assert_eq!(joined.value(Reg(2)), Value::Constant(2));
        assert_eq!(joined.argument(0), Value::Argument(0));
    }

    #[test]
    fn code_after_a_return_starts_from_the_last_call() {
        // ASM: push rbx, mov rbx, rcx, call +0, pop rbx, ret, mov rcx, rbx, call +0
        let code = [
            0x53, 0x48, 0x89, 0xcb, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x5b, 0xc3, 0x48, 0x89, 0xd9, 0xe8, 0x00, 0x00, 0x00,
            0x00,
        ];
        let (_memory, image) = image(&code, PE, false);
        let seen = states(&image);
        let (_, after_pop) = &seen[4];
        assert_eq!(after_pop.value(Reg(3)), Value::Unknown);
        let (_, pad) = seen.last().unwrap();
        assert_eq!(pad.argument(0), Value::Argument(0));
        assert_eq!(pad.value(Reg(0)), Value::Returned(Some(image.base + CODE + 9)));
    }

    #[test]
    fn a_hidden_return_pointer_is_output_and_the_arguments_after_it_count_from_zero_on_each_abi() {
        // ASM: mov rax, [rdx+0x10], mov r9, [rcx+8], call +0
        let win64 = [
            0x48, 0x8b, 0x42, 0x10, 0x4c, 0x8b, 0x49, 0x08, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        // ASM: mov rax, [rsi+0x10], mov r9, [rdi+8], call +0
        let sysv = [
            0x48, 0x8b, 0x46, 0x10, 0x4c, 0x8b, 0x4f, 0x08, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        // ASM: ldr x0, [x0, #0x10], ldr x9, [x8, #8], bl +0
        let arm64 = words(&[0xf940_0800, 0xf940_0509, 0x9400_0000]);
        for (code, header, arm64, loaded) in [
            (&win64[..], PE, false, Reg(9)),
            (&sysv[..], &b"\x7fELF"[..], false, Reg(9)),
            (&arm64[..], &[][..], true, Reg(9)),
        ] {
            let (_memory, image) = image(code, header, arm64);
            let mut seen = Vec::new();
            walk_with_output::<()>(&image, image.base + CODE, image.base + image.size, |_, state| {
                seen.push(state.clone());
                ControlFlow::Continue(())
            });
            let call = seen.last().unwrap();
            let abi = arguments::abi(&image).unwrap();
            assert_eq!(call.value(output_register(abi)), Value::Output);
            let second = argument_registers(abi)
                .iter()
                .filter(|&&reg| reg != output_register(abi))
                .nth(1);
            assert_eq!(call.value(*second.unwrap()), Value::Argument(1));
            assert_eq!(
                call.value(Reg(0)),
                Value::Loaded {
                    from: Holder::Argument(0),
                    offset: 0x10,
                    size: 8
                }
            );
            assert_eq!(
                call.value(loaded),
                Value::Loaded {
                    from: Holder::Output,
                    offset: 8,
                    size: 8
                }
            );
        }
    }

    #[test]
    fn a_vector_immediate_stored_on_the_stack_is_what_an_argument_points_to() {
        // ASM: sub rsp, 0x28, mov byte [rsp+0x20], 4, lea rdx, [rsp+0x20], xorps xmm0, xmm0, movups [rsp+0x10], xmm0,
        // lea r8, [rsp+0x10], call +0
        let code = [
            0x48, 0x83, 0xec, 0x28, 0xc6, 0x44, 0x24, 0x20, 0x04, 0x48, 0x8d, 0x54, 0x24, 0x20, 0x0f, 0x57, 0xc0, 0x0f,
            0x11, 0x44, 0x24, 0x10, 0x4c, 0x8d, 0x44, 0x24, 0x10, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_x86_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.pointee(call.argument(1)), Value::Constant(4));
        assert_eq!(call.pointee(call.argument(2)), Value::Constant(0));
        // ASM: sub sp, sp, #0x20, movi v0.16b, #4, str q0, [sp, #0x10], add x1, sp, #0x10, bl +0
        let code = words(&[
            0xd100_83ff,
            0x4f00_e480,
            0x3d80_07e0,
            arm64::encode_add_imm(1, 31, 0x10).unwrap(),
            0x9400_0000,
        ]);
        let (_memory, image) = image(&code, &[], true);
        let (_, call) = states(&image).pop().unwrap();
        assert_eq!(call.argument(1), Value::Stack(-0x10));
        assert_eq!(call.pointee(call.argument(1)), Value::Constant(0x0404_0404_0404_0404));
    }

    #[test]
    fn a_funclet_reads_the_parent_frame_through_the_establisher_frame() {
        // ASM: push rbp, sub rsp, 0x20, lea rbp, [rsp+0x20], mov [rbp-8], r8, call +0, add rsp, 0x20, pop rbp, ret
        let parent = [
            0x55, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8d, 0x6c, 0x24, 0x20, 0x4c, 0x89, 0x45, 0xf8, 0xe8, 0x00, 0x00, 0x00,
            0x00, 0x48, 0x83, 0xc4, 0x20, 0x5d, 0xc3,
        ];
        // ASM: mov [rsp+0x10], rdx, push rbp, sub rsp, 0x20, lea rbp, [rdx+0x20], mov rcx, [rbp-8], call +0
        let funclet = [
            0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8d, 0x6a, 0x20, 0x48, 0x8b, 0x4d, 0xf8,
            0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, image) = image(&[&parent[..], &funclet[..]].concat(), PE, false);
        let split = image.base + CODE + parent.len();
        let mut calls = Vec::new();
        walk_funclets::<()>(
            &image,
            Returns::InRegister,
            (image.base + CODE, split),
            &[(split, image.base + image.size)],
            |insn, state| {
                if let Op::Call(_) = insn.op {
                    calls.push(state.argument(0));
                }
                ControlFlow::Continue(())
            },
        );
        assert_eq!(calls, [Value::Argument(0), Value::Argument(2)]);
    }

    #[test]
    fn stack_arguments_come_in_above_the_return_address_and_go_out_past_the_home_area() {
        // ASM: mov al, [rsp+0x28], mov rcx, [rsp+0x30], sub rsp, 0x38, mov [rsp+0x20], rax, call +0
        let win64 = [
            0x8a, 0x44, 0x24, 0x28, 0x48, 0x8b, 0x4c, 0x24, 0x30, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0x44, 0x24, 0x20,
            0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&win64, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.argument(0), Value::Argument(5));
        assert_eq!(call.argument(4), Value::Argument(4));
        let mut first = None;
        walk_with_output::<()>(&x86, x86.base + CODE, x86.base + x86.size, |insn, state| {
            first.get_or_insert(state.load(insn.mem.unwrap(), 0, 1));
            ControlFlow::Break(())
        });
        assert_eq!(first, Some(Value::Argument(3)));
        // ASM: mov rax, [rsp+8], sub rsp, 0x18, mov [rsp], rax, call +0
        let sysv = [
            0x48, 0x8b, 0x44, 0x24, 0x08, 0x48, 0x83, 0xec, 0x18, 0x48, 0x89, 0x04, 0x24, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, elf) = image(&sysv, b"\x7fELF", false);
        let (_, call) = states(&elf).pop().unwrap();
        assert_eq!(call.argument(6), Value::Argument(6));
        assert_eq!(call.argument(7), Value::Unknown);
        // ASM: ldr x9, [sp], sub sp, sp, #0x20, str x9, [sp], bl +0
        let code = words(&[0xf940_03e9, 0xd100_83ff, 0xf900_03e9, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.argument(8), Value::Argument(8));
    }

    #[test]
    fn a_branch_tests_the_values_its_compare_read() {
        // ASM: mov al, [rsp+0x28], test al, al, je +0, cmp rcx, 2, call +0, jne +0
        let code = [
            0x8a, 0x44, 0x24, 0x28, 0x84, 0xc0, 0x74, 0x00, 0x48, 0x83, 0xf9, 0x02, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x75,
            0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let mut tests = Vec::new();
        walk::<()>(&x86, x86.base + CODE, x86.base + x86.size, |insn, state| {
            if let Op::Branch(_) = insn.op {
                tests.push(state.test(insn));
            }
            ControlFlow::Continue(())
        });
        let test = |lhs, rhs, and, size, cond| Test {
            lhs,
            rhs,
            and,
            size,
            cond,
        };
        assert_eq!(
            tests,
            [
                Some(test(Value::Argument(4), Value::Constant(0), false, 1, Cond::Equal)),
                None
            ]
        );
        // ASM: tbz w3, #0, +0x40, cmp x1, #5, b.hi +0x40, subs x0, x0, #1, b.eq +0x40
        let code = words(&[0x3600_0203, 0xf100_143f, 0x5400_0208, 0xf100_0400, 0x5400_0200]);
        let (_memory, arm) = image(&code, &[], true);
        let mut tests = Vec::new();
        let mut last = None;
        walk::<()>(&arm, arm.base + CODE, arm.base + arm.size, |insn, state| {
            if let Op::Branch(_) = insn.op {
                tests.push(state.test(insn));
                last = Some(state.value(Reg(0)));
            }
            ControlFlow::Continue(())
        });
        assert_eq!(
            tests,
            [
                Some(test(Value::Argument(3), Value::Constant(1), true, 4, Cond::Equal)),
                Some(test(Value::Argument(1), Value::Constant(5), false, 8, Cond::Above)),
                Some(test(Value::Argument(0), Value::Constant(1), false, 8, Cond::Equal)),
            ]
        );
        assert_eq!(
            last,
            Some(Value::Offset {
                from: Holder::Argument(0),
                offset: -1
            })
        );
    }

    #[test]
    fn constants_compose_through_movk_multiplies_shifts_and_indexes() {
        // ASM: mov x0, #0x123400000000, movk x0, #0x100, lsl #48, mov w8, #2, movk w8, #1, lsl #16,
        // add x1, x0, #0x10, bl +0
        let code = words(&[
            0xd2c2_4680,
            0xf2e0_2000,
            0x5280_0048,
            0x72a0_0028,
            0x9100_4001,
            0x9400_0000,
        ]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.argument(0), Value::Constant(0x0100_1234_0000_0000));
        assert_eq!(call.argument(1), Value::Constant(0x0100_1234_0000_0010));
        assert_eq!(call.value(Reg(8)), Value::Constant(0x1_0002));
        // ASM: mov w8, #3, mov w9, #0xc28, mov x10, #0x10, umaddl x0, w8, w9, x10, umull x1, w8, w9, bl +0
        let code = words(&[
            0x5280_0068,
            0x5281_8509,
            0xd280_020a,
            0x9ba9_2900,
            0x9ba9_7d01,
            0x9400_0000,
        ]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.argument(0), Value::Constant(3 * 0xc28 + 0x10));
        assert_eq!(call.argument(1), Value::Constant(3 * 0xc28));
        // ASM: mov w8, #3, mov w9, #0x41, lsl x0, x8, x9, lsl w1, w8, w9, bl +0
        let code = words(&[0x5280_0068, 0x5280_0829, 0x9ac9_2100, 0x1ac9_2101, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.argument(0), Value::Constant(6));
        assert_eq!(call.argument(1), Value::Constant(6));
        // ASM: mov ecx, 0x44, mov edx, 5, shl rdx, cl, call +0
        let code = [
            0xb9, 0x44, 0x00, 0x00, 0x00, 0xba, 0x05, 0x00, 0x00, 0x00, 0x48, 0xd3, 0xe2, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.argument(1), Value::Constant(0x50));
        // ASM: mov w8, #0x1234, and x0, x8, #0xff0, ands w1, w8, #0xf, bl +0
        let code = words(&[0x5282_4688, 0x927c_1d00, 0x7200_0d01, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.argument(0), Value::Constant(0x230));
        assert_eq!(call.argument(1), Value::Constant(4));
        // ASM: mov ecx, 0x1234, and ecx, -16, mov rdx, rcx, and edx, 0xff, call +0
        let code = [
            0xb9, 0x34, 0x12, 0x00, 0x00, 0x83, 0xe1, 0xf0, 0x48, 0x89, 0xca, 0x81, 0xe2, 0xff, 0x00, 0x00, 0x00, 0xe8,
            0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.argument(0), Value::Constant(0x1230));
        assert_eq!(call.argument(1), Value::Constant(0x30));
        // ASM: mov ecx, 3, imul rax, rcx, 0x38, shl rcx, 4, lea rax, [rdx+rcx*8+0x10], mov r8, [rax+8], call +0
        let code = [
            0xb9, 0x03, 0x00, 0x00, 0x00, 0x48, 0x6b, 0xc1, 0x38, 0x48, 0xc1, 0xe1, 0x04, 0x48, 0x8d, 0x44, 0xca, 0x10,
            0x4c, 0x8b, 0x40, 0x08, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let seen = states(&x86);
        assert_eq!(seen[2].1.value(Reg(0)), Value::Constant(0xa8));
        let (_, call) = seen.last().unwrap();
        assert_eq!(call.argument(0), Value::Constant(0x30));
        assert_eq!(
            call.value(Reg(0)),
            Value::Offset {
                from: Holder::Argument(1),
                offset: 0x190
            }
        );
        assert_eq!(
            call.argument(2),
            Value::Loaded {
                from: Holder::Argument(1),
                offset: 0x198,
                size: 8
            }
        );
    }

    #[test]
    fn an_arm64_call_to_an_outlined_run_applies_the_run() {
        // ASM: mov x19, x1, bl a, bl b, bl c, nop, ret, a: mov x0, x19, mov w2, #5, ret, b: mov x3, x0, b d,
        // d: ldr x0, [x3, #8], ret, c: ldp x29, x30, [sp], #16, ret
        let code = words(&[
            0xaa01_03f3,
            0x9400_0005,
            0x9400_0007,
            0x9400_000a,
            0xd503_201f,
            0xd65f_03c0,
            0xaa13_03e0,
            0x5280_00a2,
            0xd65f_03c0,
            0xaa00_03e3,
            0x1400_0001,
            0xf940_0460,
            0xd65f_03c0,
            0xa8c1_7bfd,
            0xd65f_03c0,
        ]);
        let (_memory, arm) = image(&code, &[], true);
        let seen = states(&arm);
        assert_eq!(seen[2].1.value(Reg(0)), Value::Argument(1));
        assert_eq!(seen[2].1.value(Reg(2)), Value::Constant(5));
        let (_, after_tail) = &seen[3];
        assert_eq!(after_tail.value(Reg(3)), Value::Argument(1));
        assert_eq!(
            after_tail.value(Reg(0)),
            Value::Loaded {
                from: Holder::Argument(1),
                offset: 8,
                size: 8
            }
        );
        assert_eq!(after_tail.value(Reg(2)), Value::Constant(5));
        let (_, after_epilogue) = &seen[4];
        assert_eq!(
            after_epilogue.value(Reg(0)),
            Value::Returned(Some(arm.base + CODE + 0x34))
        );
        assert_eq!(after_epilogue.value(Reg(2)), Value::Unknown);
        assert_eq!(after_epilogue.value(Reg(19)), Value::Argument(1));
        let mut visited = Vec::new();
        walk_outlined::<()>(
            &arm,
            Returns::InRegister,
            arm.base + CODE,
            arm.base + CODE + 0x18,
            |insn, state| {
                visited.push((insn.at - arm.base - CODE, state.value(Reg(3))));
                ControlFlow::Continue(())
            },
        );
        let ats: Vec<usize> = visited.iter().map(|&(at, _)| at).collect();
        assert_eq!(ats, [0, 4, 0x18, 0x1c, 8, 0x24, 0x2c, 0xc, 0x10, 0x14]);
        assert_eq!(visited[6].1, Value::Argument(1));
        // ASM: call leaf, nop, ret, leaf: mov rax, rcx, ret
        let code = [0xe8, 0x02, 0x00, 0x00, 0x00, 0x90, 0xc3, 0x48, 0x89, 0xc8, 0xc3];
        let (_memory, x86) = image(&code, PE, false);
        let seen = states(&x86);
        assert_eq!(seen[1].1.value(Reg(0)), Value::Returned(Some(x86.base + CODE + 7)));
    }

    #[test]
    fn a_call_returns_a_pair_in_its_two_return_registers() {
        // ASM: call +0, mov rcx, [rdx+0x18], call +0
        let code = [
            0xe8, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x4a, 0x18, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let callee = Some(x86.base + CODE + 5);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.value(Reg(0)), Value::Returned(callee));
        assert_eq!(
            call.argument(0),
            Value::Loaded {
                from: Holder::SecondReturned(callee),
                offset: 0x18,
                size: 8
            }
        );
        // ASM: bl +4, ldr x8, [x1, #0x18], bl +0
        let code = words(&[0x9400_0001, 0xf940_0c28, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let callee = Some(arm.base + CODE + 4);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.value(Reg(1)), Value::SecondReturned(callee));
        assert_eq!(
            call.value(Reg(8)),
            Value::Loaded {
                from: Holder::SecondReturned(callee),
                offset: 0x18,
                size: 8
            }
        );
    }

    #[test]
    fn a_pointer_loaded_from_a_field_keeps_where_it_was_loaded_from() {
        let through = Holder::Loaded {
            from: Root::Argument(0),
            offset: 8,
        };
        // ASM: mov rax, [rcx+8], mov rdx, [rax+0x10], lea r8, [rax+0x18], mov r9, [rdx+8], call +0
        let code = [
            0x48, 0x8b, 0x41, 0x08, 0x48, 0x8b, 0x50, 0x10, 0x4c, 0x8d, 0x40, 0x18, 0x4c, 0x8b, 0x4a, 0x08, 0xe8, 0x00,
            0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(
            call.argument(1),
            Value::Loaded {
                from: through,
                offset: 0x10,
                size: 8
            }
        );
        assert_eq!(
            call.argument(2),
            Value::Offset {
                from: through,
                offset: 0x18
            }
        );
        assert_eq!(
            call.argument(3),
            Value::Loaded {
                from: Holder::Register(Reg(2)),
                offset: 8,
                size: 8
            }
        );
        // ASM: ldr x8, [x0, #8], ldr x1, [x8, #0x10], add x2, x8, #0x18, bl +0
        let code = words(&[
            0xf940_0408,
            0xf940_0901,
            arm64::encode_add_imm(2, 8, 0x18).unwrap(),
            0x9400_0000,
        ]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(
            call.argument(1),
            Value::Loaded {
                from: through,
                offset: 0x10,
                size: 8
            }
        );
        assert_eq!(
            call.argument(2),
            Value::Offset {
                from: through,
                offset: 0x18
            }
        );
    }

    #[test]
    fn a_stack_slot_the_walk_does_not_know_reads_as_that_slot() {
        // ASM: sub rsp, 0x28, mov rcx, [rsp+0x10], mov rdx, [rcx+8], mov r8d, [rsp+0x20], call +0
        let code = [
            0x48, 0x83, 0xec, 0x28, 0x48, 0x8b, 0x4c, 0x24, 0x10, 0x48, 0x8b, 0x51, 0x08, 0x44, 0x8b, 0x44, 0x24, 0x20,
            0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(
            call.argument(0),
            Value::Loaded {
                from: Holder::Stack,
                offset: -0x18,
                size: 8
            }
        );
        assert_eq!(
            call.argument(1),
            Value::Loaded {
                from: Holder::Loaded {
                    from: Root::Stack,
                    offset: -0x18
                },
                offset: 8,
                size: 8
            }
        );
        assert_eq!(
            call.argument(2),
            Value::Loaded {
                from: Holder::Stack,
                offset: -8,
                size: 4
            }
        );
        // ASM: sub sp, sp, #0x20, ldr x1, [sp, #8], bl +0
        let code = words(&[0xd100_83ff, 0xf940_07e1, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(
            call.argument(1),
            Value::Loaded {
                from: Holder::Stack,
                offset: -0x18,
                size: 8
            }
        );
    }

    #[test]
    fn a_string_copy_is_sized_by_its_count_and_moves_stack_slots() {
        // ASM: mov rbx, rcx, sub rsp, 0x40, mov qword [rsp+0x10], 7, lea rsi, [rsp+0x10], lea rdi, [rsp+0x20],
        // mov ecx, 8, rep movsb, mov rdx, [rsp+0x20], mov rdi, rbx, mov ecx, 0x30, rep movsq, call +0
        let code = [
            0x48, 0x89, 0xcb, 0x48, 0x83, 0xec, 0x40, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x07, 0x00, 0x00, 0x00, 0x48, 0x8d,
            0x74, 0x24, 0x10, 0x48, 0x8d, 0x7c, 0x24, 0x20, 0xb9, 0x08, 0x00, 0x00, 0x00, 0xf3, 0xa4, 0x48, 0x8b, 0x54,
            0x24, 0x20, 0x48, 0x89, 0xdf, 0xb9, 0x30, 0x00, 0x00, 0x00, 0xf3, 0x48, 0xa5, 0xe8, 0x00, 0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let mut copies = Vec::new();
        let mut call = None;
        walk_with_output::<()>(&x86, x86.base + CODE, x86.base + x86.size, |insn, state| {
            match insn.op {
                Op::Copy { dst, src, count, size } => {
                    copies.push((state.value(dst), state.value(src), state.value(count), size));
                }
                Op::Call(_) => call = Some(state.argument(1)),
                _ => {}
            }
            ControlFlow::Continue(())
        });
        assert_eq!(
            copies,
            [
                (Value::Stack(-0x20), Value::Stack(-0x30), Value::Constant(8), 1),
                (Value::Output, Value::Unknown, Value::Constant(0x30), 8),
            ]
        );
        assert_eq!(call, Some(Value::Constant(7)));
    }

    #[test]
    fn a_jump_table_entry_at_a_known_index_is_read_from_the_image() {
        // ASM: lea rcx, [rip+0x20], mov edx, 2, movsxd rax, dword [rcx+rdx*4], call +0
        let code = [
            0x48, 0x8d, 0x0d, 0x20, 0x00, 0x00, 0x00, 0xba, 0x02, 0x00, 0x00, 0x00, 0x48, 0x63, 0x04, 0x91, 0xe8, 0x00,
            0x00, 0x00, 0x00,
        ];
        let (_memory, x86) = image(&code, PE, false);
        let (_, call) = states(&x86).pop().unwrap();
        assert_eq!(call.value(Reg(0)), Value::Static(x86.base + CODE + 7 + 0x20 + 8));
        // ASM: adr x9, +0x40, mov w8, #2, ldrsw x10, [x9, x8, lsl #2], ldrb w11, [x9, x1], bl +0
        let code = words(&[0x1000_0209, 0x5280_0048, 0xb8a8_792a, 0x3861_692b, 0x9400_0000]);
        let (_memory, arm) = image(&code, &[], true);
        let (_, call) = states(&arm).pop().unwrap();
        assert_eq!(call.value(Reg(10)), Value::Static(arm.base + CODE + 0x40 + 8));
        assert_eq!(call.value(Reg(11)), Value::Unknown);
    }

    #[test]
    fn a_float_branch_tests_by_its_ordered_meaning_on_both_isas() {
        let tests = |image: &Image| {
            let mut tests = Vec::new();
            walk::<()>(image, image.base + CODE, image.base + image.size, |insn, state| {
                if let Op::Branch(_) = insn.op {
                    tests.push((state.test(insn), state.float_test(insn)));
                }
                ControlFlow::Continue(())
            });
            tests
        };
        let test = |rhs, cond| Test {
            lhs: Value::Unknown,
            rhs,
            and: false,
            size: 4,
            cond,
        };
        // ASM: ucomiss xmm0, [rip+0x20], jae +0, jb +0
        let code = [0x0f, 0x2e, 0x05, 0x20, 0x00, 0x00, 0x00, 0x73, 0x00, 0x72, 0x00];
        let (_memory, x86) = image(&code, PE, false);
        let pool = Value::Static(x86.base + CODE + 7 + 0x20);
        assert_eq!(
            tests(&x86),
            [
                (None, Some(test(pool, Cond::GreaterOrEqual))),
                (None, Some(test(pool, Cond::Less))),
            ]
        );
        // ASM: fmov s0, #1.0, fcmp s1, s0, b.ge +0x100, b.mi +0x100, cmp x0, #1, b.eq +8
        let code = words(&[
            0x1e2e_1000,
            0x1e20_2020,
            0x5400_080a,
            0x5400_0804,
            0xf100_041f,
            0x5400_0040,
        ]);
        let (_memory, arm) = image(&code, &[], true);
        let one = Value::Constant(1.0f32.to_bits().into());
        let int = Test {
            lhs: Value::Argument(0),
            rhs: Value::Constant(1),
            and: false,
            size: 8,
            cond: Cond::Equal,
        };
        assert_eq!(
            tests(&arm),
            [
                (None, Some(test(one, Cond::GreaterOrEqual))),
                (None, Some(test(one, Cond::Less))),
                (Some(int), None),
            ]
        );
    }
}
