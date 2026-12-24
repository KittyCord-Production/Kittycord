// How many arguments an x86-64 function reads. The first ones come in registers (four on
// Windows x64, six in the System V ABI of Linux and macOS), so only a read of the caller's
// frame above the return address (and the Windows shadow space) shows a later one.

use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use iced_x86::{
    Code, ConditionCode, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess,
    OpKind, Register,
};

use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::image::Image;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abi {
    Win64,
    SysV,
    Arm64,
}

impl Abi {
    pub fn registers(self) -> usize {
        match self {
            Abi::Win64 => 4,
            Abi::SysV => 6,
            Abi::Arm64 => 8,
        }
    }

    fn first_stack_argument(self) -> i64 {
        match self {
            Abi::Win64 => 0x28,
            Abi::SysV => 8,
            Abi::Arm64 => 0,
        }
    }

    fn preserved(self) -> &'static [Register] {
        match self {
            Abi::Win64 => &[
                Register::RBX,
                Register::RBP,
                Register::RSI,
                Register::RDI,
                Register::R12,
                Register::R13,
                Register::R14,
                Register::R15,
            ],
            Abi::SysV => &[
                Register::RBX,
                Register::RBP,
                Register::R12,
                Register::R13,
                Register::R14,
                Register::R15,
            ],
            Abi::Arm64 => &[],
        }
    }

    fn stack_probe(self) -> Option<&'static [u8]> {
        match self {
            Abi::Win64 => Some(&CHKSTK),
            Abi::SysV | Abi::Arm64 => None,
        }
    }
}

// ASM: the whole of MSVC's __chkstk, which a Windows function calls with its frame size in eax.
const CHKSTK: [u8; 78] = [
    0x48, 0x83, 0xEC, 0x10, 0x4C, 0x89, 0x14, 0x24, 0x4C, 0x89, 0x5C, 0x24, 0x08, 0x4D, 0x33, 0xDB, 0x4C, 0x8D, 0x54,
    0x24, 0x18, 0x4C, 0x2B, 0xD0, 0x4D, 0x0F, 0x42, 0xD3, 0x65, 0x4C, 0x8B, 0x1C, 0x25, 0x10, 0x00, 0x00, 0x00, 0x4D,
    0x3B, 0xD3, 0x73, 0x16, 0x66, 0x41, 0x81, 0xE2, 0x00, 0xF0, 0x4D, 0x8D, 0x9B, 0x00, 0xF0, 0xFF, 0xFF, 0x41, 0xC6,
    0x03, 0x00, 0x4D, 0x3B, 0xD3, 0x75, 0xF0, 0x4C, 0x8B, 0x14, 0x24, 0x4C, 0x8B, 0x5C, 0x24, 0x08, 0x48, 0x83, 0xC4,
    0x10, 0xC3,
];

const PAGE: i64 = 0x1000;
const TAIL_HOPS: usize = 8;
const LEAF_BYTES: usize = 0x100;
const TABLE_ENTRIES: usize = 0x400;
const TABLE_GAP: usize = 4;
const VALUES: usize = 4;
const PASSES: usize = 8;
const SYSV_ARGUMENTS: [Register; 6] = [
    Register::RDI,
    Register::RSI,
    Register::RDX,
    Register::RCX,
    Register::R8,
    Register::R9,
];

#[allow(dead_code)]
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Arm64,
    NotAFunctionStart(usize),
    OutsideImage,
    Undecodable(usize),
    TailJump { at: usize, target: usize },
    CallInsideFunction { at: usize, target: usize },
    BranchOutsideBody { at: usize, target: usize },
    NotStackProbe { at: usize, target: usize },
    UnknownStackChange(usize),
    FrameDiffersAtBranch(usize),
    MixedFramePointer(usize),
    IndirectJumpFramePointer(usize),
    UnsettledFramePointer(usize),
    UnfollowedFramePointerWrite(usize),
    FrameUnderflow(usize),
    StackReadAfterRestore(usize),
    BranchAfterRestore(usize),
    FramePointerAfterRestore(usize),
    IndexedStackRead(usize),
    Fewer { found: usize, forwarded: usize },
    More { found: usize, forwarded: usize },
}

impl Refusal {
    pub fn describe(&self, what: &str) -> String {
        match self {
            Refusal::Arm64 => format!("{what} is arm64 code, and the argument check reads only x86-64 code."),
            Refusal::NotAFunctionStart(at) => format!("{what} at {at:#x} is not the start of a function."),
            Refusal::OutsideImage => format!("{what} lies outside the image."),
            Refusal::Undecodable(at) => format!("{what} has bytes at {at:#x} that do not decode."),
            Refusal::TailJump { at, target } => format!(
                "{what} jumps out of the function at {at:#x} to {target:#x}, where the argument check cannot follow."
            ),
            Refusal::CallInsideFunction { at, target } => format!(
                "{what} calls into its own body at {at:#x}, to {target:#x}, where the argument check cannot follow."
            ),
            Refusal::BranchOutsideBody { at, target } => format!(
                "{what} branches at {at:#x} to {target:#x}, which is not the start of an instruction in its body."
            ),
            Refusal::NotStackProbe { at, target } => format!(
                "{what} reserves its stack at {at:#x} through a call to {target:#x}, which is not the stack probe."
            ),
            Refusal::UnknownStackChange(at) => {
                format!("{what} moves the stack pointer at {at:#x} in a way the argument check does not follow.")
            }
            Refusal::FrameDiffersAtBranch(at) => {
                format!("{what} branches, or is branched to, at {at:#x} with a stack depth other than its body's.")
            }
            Refusal::MixedFramePointer(at) => {
                format!("{what} reads through rbp at {at:#x}, where its paths disagree on what rbp points at.")
            }
            Refusal::IndirectJumpFramePointer(at) => {
                format!("{what} reads through rbp at {at:#x}, where an indirect jump may land with another rbp.")
            }
            Refusal::UnsettledFramePointer(at) => {
                format!("{what} branches back to {at:#x} with an rbp the argument check could not settle.")
            }
            Refusal::UnfollowedFramePointerWrite(at) => format!(
                "{what} changes rbp at {at:#x}, while rbp points into its frame, in a way the argument check does not follow."
            ),
            Refusal::FrameUnderflow(at) => format!("{what} releases more stack at {at:#x} than it reserved."),
            Refusal::StackReadAfterRestore(at) => {
                format!("{what} reads the stack at {at:#x} after restoring the stack pointer from rbp.")
            }
            Refusal::BranchAfterRestore(at) => {
                format!("{what} branches, or is branched to, at {at:#x} after restoring the stack pointer from rbp.")
            }
            Refusal::FramePointerAfterRestore(at) => {
                format!("{what} sets rbp from the stack pointer at {at:#x} after restoring the stack pointer from rbp.")
            }
            Refusal::IndexedStackRead(at) => {
                format!("{what} reads the stack through an index register at {at:#x}.")
            }
            Refusal::Fewer { found, forwarded } => {
                format!("{what} reads {found} arguments, fewer than the {forwarded} its hook passes on.")
            }
            Refusal::More { found, forwarded } => {
                format!("{what} reads {found} arguments, more than the {forwarded} its hook passes on.")
            }
        }
    }
}

pub fn abi(image: &Image) -> Result<Abi, Refusal> {
    if image.arm64 {
        Ok(Abi::Arm64)
    } else if image.read(image.base, 2) == Some(&b"MZ"[..]) {
        Ok(Abi::Win64)
    } else {
        Ok(Abi::SysV)
    }
}

pub fn stack_probe(image: &Image, abi: Abi) -> impl Fn(usize) -> bool + '_ {
    let darwin_chkstk = matches!(abi, Abi::Arm64)
        .then(|| image.macho_got_symbol(b"___chkstk_darwin"))
        .flatten();
    move |at| match abi {
        Abi::Arm64 if image.read(image.base, 2) == Some(b"MZ") => {
            let decode = |pc| {
                let word = u32::from_le_bytes(image.read(pc, 4)?.try_into().ok()?);
                Some(arm64::decode(word, pc))
            };
            let target = match (decode(at), decode(at + 4), decode(at + 8)) {
                (Some(first), Some(second), Some(third)) => arm64::veneer(first, second, third).unwrap_or(at),
                _ => at,
            };
            matches!(
                decode(target),
                Some(Ins::Load {
                    rt: 17,
                    rn: 18,
                    offset: 16,
                    ..
                })
            ) && matches!(
                decode(target + 4),
                Some(Ins::AddReg {
                    rd: 16,
                    rn: 31,
                    rm: 15,
                    sub: true,
                    flags: true,
                    extended: true
                })
            ) && matches!(decode(target + 20), Some(Ins::Ret))
        }
        Abi::Arm64 => darwin_chkstk == Some(at),
        _ => abi
            .stack_probe()
            .is_some_and(|probe| image.read(at, probe.len()) == Some(probe)),
    }
}

fn is_register(ins: &Instruction, operand: u32, register: Register) -> bool {
    ins.op_kind(operand) == OpKind::Register && ins.op_register(operand) == register
}

fn immediate(ins: &Instruction, operand: u32) -> Option<i64> {
    matches!(ins.op_kind(operand), OpKind::Immediate8to64 | OpKind::Immediate32to64)
        .then(|| ins.immediate(operand) as i64)
}

fn rsp_reserved_by(ins: &Instruction) -> Option<i64> {
    (ins.mnemonic() == Mnemonic::Sub && is_register(ins, 0, Register::RSP))
        .then(|| immediate(ins, 1))
        .flatten()
}

fn leaves_function(ins: &Instruction, function: &Range<usize>) -> Option<usize> {
    let target = ins.near_branch_target() as usize;
    (ins.op0_kind() == OpKind::NearBranch64 && ins.mnemonic() != Mnemonic::Call && !function.contains(&target))
        .then_some(target)
}

fn calls_inside_function(ins: &Instruction, function: &Range<usize>) -> Option<usize> {
    let target = ins.near_branch_target() as usize;
    (ins.op0_kind() == OpKind::NearBranch64
        && ins.mnemonic() == Mnemonic::Call
        && target != function.start
        && function.contains(&target))
    .then_some(target)
}

fn branches_conditionally(ins: &Instruction) -> bool {
    ins.is_jcc_short_or_near() || ins.is_jcx_short() || ins.is_loop() || ins.is_loopcc()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RbpWrite {
    Untouched,
    Replaced,
    Unfollowed,
}

fn rbp_write(info: &mut InstructionInfoFactory, ins: &Instruction) -> RbpWrite {
    if ins.mnemonic() == Mnemonic::Leave {
        return RbpWrite::Replaced;
    }
    let (mut read, mut written) = (false, false);
    for used in info.info(ins).used_registers() {
        if used.register().full_register() != Register::RBP {
            continue;
        }
        match used.access() {
            OpAccess::Write => written = true,
            OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite => return RbpWrite::Unfollowed,
            _ => read = true,
        }
    }
    match (written, read) {
        (false, _) => RbpWrite::Untouched,
        (true, false) => RbpWrite::Replaced,
        (true, true) => RbpWrite::Unfollowed,
    }
}

struct Reserved {
    size: i64,
    instructions: usize,
}

fn probe_call(next: &[Instruction], probe: &dyn Fn(usize) -> bool) -> Result<Option<Reserved>, Refusal> {
    let [mov, call, sub, ..] = next else {
        return Ok(None);
    };
    if mov.code() != Code::Mov_r32_imm32
        || mov.op0_register() != Register::EAX
        || call.code() != Code::Call_rel32_64
        || sub.code() != Code::Sub_rm64_r64
        || !is_register(sub, 0, Register::RSP)
        || sub.op1_register() != Register::RAX
    {
        return Ok(None);
    }
    let target = call.near_branch_target() as usize;
    if !probe(target) {
        return Err(Refusal::NotStackProbe {
            at: call.ip() as usize,
            target,
        });
    }
    Ok(Some(Reserved {
        size: i64::from(mov.immediate32()),
        instructions: 3,
    }))
}

fn probed_page(next: &[Instruction]) -> Option<Reserved> {
    let [sub, store, then, ..] = next else {
        return None;
    };
    (rsp_reserved_by(sub) == Some(PAGE)
        && store.code() == Code::Mov_rm64_imm32
        && store.memory_base() == Register::RSP
        && store.memory_index() == Register::None
        && store.memory_displacement64() == 0
        && store.immediate(1) == 0
        // LLVM writes an 8 byte remainder as push rax.
        && (rsp_reserved_by(then).is_some() || then.mnemonic() == Mnemonic::Push && is_register(then, 0, Register::RAX)))
    .then_some(Reserved {
        size: PAGE,
        instructions: 2,
    })
}

fn reserved_frame(
    next: &[Instruction],
    targets: &HashSet<u64>,
    probe: &dyn Fn(usize) -> bool,
) -> Result<Option<Reserved>, Refusal> {
    let reserved = match probe_call(next, probe)? {
        Some(reserved) => Some(reserved),
        None => probed_page(next),
    };
    Ok(reserved.filter(|reserved| {
        next[1..reserved.instructions]
            .iter()
            .all(|ins| !targets.contains(&ins.ip()))
    }))
}

enum Effect {
    PushRegister,
    PushValue,
    Pop,
    Reserve(i64),
    Release(i64),
    FramePointerAt(i64),
    FramePointerCopy,
    RestoreFromFramePointer,
    OtherStackChange,
    Jump(Option<u64>),
    ConditionalJump(u64),
    Exit,
    Other,
}

fn branch_target(ins: &Instruction) -> Option<u64> {
    (ins.op0_kind() == OpKind::NearBranch64).then(|| ins.near_branch_target())
}

fn effect(ins: &Instruction) -> Effect {
    let into = |register| is_register(ins, 0, register);
    match ins.mnemonic() {
        Mnemonic::Push | Mnemonic::Pop | Mnemonic::Pushf | Mnemonic::Popf
            if ins.stack_pointer_increment().abs() != 8 =>
        {
            Effect::OtherStackChange
        }
        Mnemonic::Pushfq | Mnemonic::Enter => Effect::OtherStackChange,
        Mnemonic::Push => match ins.op0_kind() {
            OpKind::Register => Effect::PushRegister,
            _ => Effect::PushValue,
        },
        Mnemonic::Pop if !into(Register::RSP) => Effect::Pop,
        Mnemonic::Popfq => Effect::Pop,
        Mnemonic::Leave => Effect::RestoreFromFramePointer,
        Mnemonic::Sub if into(Register::RSP) => immediate(ins, 1).map_or(Effect::OtherStackChange, Effect::Reserve),
        Mnemonic::Add if into(Register::RSP) => immediate(ins, 1).map_or(Effect::OtherStackChange, Effect::Release),
        Mnemonic::Lea
            if into(Register::RBP) && ins.memory_base() == Register::RSP && ins.memory_index() == Register::None =>
        {
            Effect::FramePointerAt(ins.memory_displacement64() as i64)
        }
        Mnemonic::Mov if into(Register::RBP) && ins.op1_register() == Register::RSP => Effect::FramePointerCopy,
        Mnemonic::Mov | Mnemonic::Lea
            if into(Register::RSP) && (ins.memory_base() == Register::RBP || ins.op1_register() == Register::RBP) =>
        {
            Effect::RestoreFromFramePointer
        }
        _ if into(Register::RSP) => Effect::OtherStackChange,
        Mnemonic::Jmp => Effect::Jump(branch_target(ins)),
        Mnemonic::Ret | Mnemonic::Ud2 | Mnemonic::Int3 => Effect::Exit,
        _ if branches_conditionally(ins) => Effect::ConditionalJump(ins.near_branch_target()),
        _ => Effect::Other,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FramePointer {
    Unreached,
    Absent,
    At(i64),
    Mixed,
}

impl FramePointer {
    fn merge(self, other: FramePointer) -> FramePointer {
        match (self, other) {
            (FramePointer::Unreached, other) => other,
            (known, FramePointer::Unreached) => known,
            _ if self == other => self,
            _ => FramePointer::Mixed,
        }
    }
}

#[derive(Clone, Copy)]
struct Values {
    known: [i64; VALUES],
    len: usize,
}

impl Values {
    fn one(value: i64) -> Values {
        Values {
            known: [value; VALUES],
            len: 1,
        }
    }

    fn get(&self) -> &[i64] {
        &self.known[..self.len]
    }

    fn union(mut self, other: Values) -> Option<Values> {
        for &value in other.get() {
            if !self.get().contains(&value) {
                *self.known.get_mut(self.len)? = value;
                self.len += 1;
            }
        }
        Some(self)
    }

    fn covers(&self, other: &Values) -> bool {
        other.get().iter().all(|value| self.get().contains(value))
    }

    fn map(self, step: impl Fn(i64) -> i64) -> Values {
        let mut mapped = Values { len: 0, ..self };
        for &value in self.get() {
            mapped = mapped.union(Values::one(step(value))).unwrap_or(mapped);
        }
        mapped
    }

    fn retain(self, keep: impl Fn(i64) -> bool) -> Values {
        let mut kept = Values { len: 0, ..self };
        for &value in self.get().iter().filter(|&&value| keep(value)) {
            kept.known[kept.len] = value;
            kept.len += 1;
        }
        kept
    }
}

#[derive(Clone, Copy, Default)]
struct Constants {
    registers: [Option<Values>; 16],
    pushed: Option<Values>,
    compared: Option<(Register, i64, usize)>,
}

impl Constants {
    fn unreached() -> Constants {
        let none = Some(Values {
            known: [0; VALUES],
            len: 0,
        });
        Constants {
            registers: [none; 16],
            pushed: none,
            compared: None,
        }
    }

    fn merge(self, other: Constants) -> Constants {
        let union = |a: Option<Values>, b: Option<Values>| a.zip(b).and_then(|(a, b)| a.union(b));
        Constants {
            registers: std::array::from_fn(|at| union(self.registers[at], other.registers[at])),
            pushed: union(self.pushed, other.pushed),
            compared: self.compared.filter(|_| self.compared == other.compared),
        }
    }

    fn covers(&self, other: &Constants) -> bool {
        let covers = |a: &Option<Values>, b: &Option<Values>| match (a, b) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(a), Some(b)) => a.covers(b),
        };
        self.registers.iter().zip(&other.registers).all(|(a, b)| covers(a, b))
            && covers(&self.pushed, &other.pushed)
            && (self.compared.is_none() || self.compared == other.compared)
    }

    fn get(&self, register: Register) -> Option<Values> {
        register.is_gpr64().then(|| self.registers[register.number()]).flatten()
    }

    fn branched(mut self, compared: Option<(Register, i64, usize)>, ins: &Instruction, taken: bool) -> Constants {
        let Some((register, against, size)) = compared else {
            return self;
        };
        let operands = |value: i64| match size {
            4 => (value as u32 as u64, i64::from(value as i32)),
            _ => (value as u64, value),
        };
        let (bound, signed_bound) = operands(against);
        let holds = |value: i64| {
            let (unsigned, signed) = operands(value);
            match ins.condition_code() {
                ConditionCode::e => Some(unsigned == bound),
                ConditionCode::ne => Some(unsigned != bound),
                ConditionCode::b => Some(unsigned < bound),
                ConditionCode::ae => Some(unsigned >= bound),
                ConditionCode::be => Some(unsigned <= bound),
                ConditionCode::a => Some(unsigned > bound),
                ConditionCode::l => Some(signed < signed_bound),
                ConditionCode::ge => Some(signed >= signed_bound),
                ConditionCode::le => Some(signed <= signed_bound),
                ConditionCode::g => Some(signed > signed_bound),
                _ => None,
            }
        };
        let Some(values) = self.get(register) else {
            return self;
        };
        if !ins.is_jcc_short_or_near() || values.get().iter().any(|&value| holds(value).is_none()) {
            return self;
        }
        self.registers[register.number()] = Some(values.retain(|value| holds(value) == Some(taken)));
        self
    }

    fn after(mut self, abi: Abi, info: &mut InstructionInfoFactory, ins: &Instruction) -> Constants {
        let before = self;
        if ins.mnemonic() == Mnemonic::Call {
            let mut kept = Constants::default();
            for register in abi.preserved() {
                kept.registers[register.number()] = before.registers[register.number()];
            }
            return kept;
        }
        for used in info.info(ins).used_registers() {
            let register = used.register().full_register();
            if register.is_gpr64() && !matches!(used.access(), OpAccess::Read | OpAccess::CondRead) {
                self.registers[register.number()] = None;
            }
        }
        let size = (ins.op0_kind() == OpKind::Register)
            .then(|| ins.op0_register().size())
            .filter(|size| matches!(size, 4 | 8));
        let operand = matches!(
            ins.op1_kind(),
            OpKind::Immediate32 | OpKind::Immediate8to32 | OpKind::Immediate8to64 | OpKind::Immediate32to64
        )
        .then(|| ins.immediate(1) as i64);
        let step = match ins.mnemonic() {
            Mnemonic::Inc => Some(1),
            Mnemonic::Dec => Some(-1),
            Mnemonic::Add => operand,
            Mnemonic::Sub => operand.map(i64::wrapping_neg),
            _ => None,
        };
        let values = match ins.code() {
            Code::Mov_r32_imm32 => Some(Values::one(i64::from(ins.immediate32()))),
            Code::Mov_r64_imm64 => Some(Values::one(ins.immediate64() as i64)),
            Code::Mov_rm64_imm32 if ins.op0_kind() == OpKind::Register => immediate(ins, 1).map(Values::one),
            Code::Pop_r64 => before.pushed,
            _ if size.is_some()
                && ins.mnemonic() == Mnemonic::Xor
                && ins.op1_kind() == OpKind::Register
                && ins.op1_register() == ins.op0_register() =>
            {
                Some(Values::one(0))
            }
            _ => size.zip(step).and_then(|(size, step)| {
                let values = before.get(ins.op0_register().full_register())?;
                Some(values.map(|value| match size {
                    4 => i64::from(value.wrapping_add(step) as u32),
                    _ => value.wrapping_add(step),
                }))
            }),
        };
        self.compared = size
            .zip(operand)
            .filter(|_| ins.mnemonic() == Mnemonic::Cmp)
            .map(|(size, operand)| (ins.op0_register().full_register(), operand, size));
        if values.is_some() {
            self.registers[ins.op0_register().full_register().number()] = values;
        }
        self.pushed = match ins.code() {
            Code::Pushq_imm8 | Code::Pushq_imm32 => immediate(ins, 0).map(Values::one),
            _ if ins.mnemonic() == Mnemonic::Jmp => before.pushed,
            _ => None,
        };
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Frame {
    depth: i64,
    base: FramePointer,
}

#[derive(Clone, Copy)]
enum Phase {
    Prologue,
    Body { entry: Frame },
    Restored { entry: Frame },
}

enum Stop {
    Refused(Refusal),
    Mixed(u64, FramePointer),
    Indirect(FramePointer),
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Stop {
        Stop::Refused(refusal)
    }
}

struct Reader<'a> {
    abi: Abi,
    function: Range<usize>,
    targets: &'a HashSet<u64>,
    starts: &'a HashSet<u64>,
    pops: &'a HashSet<u64>,
    bases: &'a HashMap<u64, FramePointer>,
    unsettled: &'a HashSet<u64>,
    heads: &'a HashSet<u64>,
    tables: &'a HashMap<u64, Vec<u64>>,
    assumed: &'a HashMap<u64, Constants>,
    indirect: Option<FramePointer>,
    probe: &'a dyn Fn(usize) -> bool,
    table: &'a dyn Fn(usize) -> Option<i32>,
    tail: &'a dyn Fn(usize) -> Option<usize>,
    wrap_at: Option<u64>,
    info: InstructionInfoFactory,
    phase: Phase,
    frame: Frame,
    constants: Constants,
    body_start: u64,
    arriving: HashMap<u64, FramePointer>,
    arriving_constants: HashMap<u64, Constants>,
    entered: HashMap<u64, Constants>,
    depths: HashMap<u64, i64>,
    reachable: bool,
    written: u16,
    highest: usize,
}

impl Reader<'_> {
    fn start_body(&mut self, base: FramePointer) -> Frame {
        let entry = Frame {
            depth: self.frame.depth,
            base,
        };
        self.phase = Phase::Body { entry };
        entry
    }

    fn at_entry_frame(&self) -> bool {
        self.wrap_at.is_some()
            && self.frame.depth == 0
            && matches!(self.frame.base, FramePointer::Absent | FramePointer::Unreached)
    }

    fn landing(&self, base: FramePointer) -> FramePointer {
        self.indirect.map_or(base, |indirect| indirect.merge(base))
    }

    fn jump_indirect(&self) -> Result<(), Stop> {
        let landing = self.landing(self.frame.base);
        if self.indirect == Some(landing) {
            Ok(())
        } else {
            Err(Stop::Indirect(landing))
        }
    }

    fn branch(&self, entry: Frame, at: usize, popped_at: Option<u64>) -> Result<(), Refusal> {
        if let Phase::Restored { .. } = self.phase {
            Err(Refusal::BranchAfterRestore(at))
        } else if self.frame.depth == entry.depth
            || self.at_entry_frame()
            || (self.frame.depth == entry.depth + 8 && popped_at.is_some_and(|target| self.pops.contains(&target)))
        {
            Ok(())
        } else {
            Err(Refusal::FrameDiffersAtBranch(at))
        }
    }

    fn reach(&mut self, target: u64, at: usize) -> Result<(), Stop> {
        if target < self.body_start || !self.starts.contains(&target) {
            return Err(Refusal::BranchOutsideBody {
                at,
                target: target as usize,
            }
            .into());
        }
        if *self.depths.entry(target).or_insert(self.frame.depth) != self.frame.depth {
            return Err(Refusal::FrameDiffersAtBranch(at).into());
        }
        let constants = self.constants;
        self.arriving_constants
            .entry(target)
            .and_modify(|known| *known = known.merge(constants))
            .or_insert(constants);
        match self.arriving.entry(target) {
            Entry::Occupied(mut known) => {
                let merged = known.get().merge(self.frame.base);
                if merged != *known.get() {
                    if target <= at as u64 {
                        return Err(Stop::Mixed(target, merged));
                    }
                    known.insert(merged);
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(self.frame.base);
            }
        }
        Ok(())
    }

    fn arrive(&mut self, at: usize, entry: Frame) -> Result<(), Stop> {
        let ip = at as u64;
        let assumed = if self.at_entry_frame() { self.frame } else { entry };
        let (base, depth) = if self.targets.contains(&ip) {
            let falling = if self.reachable {
                self.branch(entry, at, Some(ip))?;
                if *self.depths.entry(ip).or_insert(self.frame.depth) != self.frame.depth {
                    return Err(Refusal::FrameDiffersAtBranch(at).into());
                }
                Some(self.frame.base)
            } else {
                None
            };
            let base = [falling, self.arriving.get(&ip).copied(), self.bases.get(&ip).copied()]
                .into_iter()
                .flatten()
                .fold(FramePointer::Unreached, FramePointer::merge);
            let base = if base == FramePointer::Unreached {
                self.indirect.unwrap_or(base)
            } else {
                base
            };
            self.arriving.insert(ip, base);
            (base, *self.depths.entry(ip).or_insert(assumed.depth))
        } else if !self.reachable {
            (self.indirect.unwrap_or(entry.base), entry.depth)
        } else {
            return Ok(());
        };
        self.frame = Frame { depth, base };
        self.phase = Phase::Body { entry };
        self.reachable = true;
        self.written = 0;
        Ok(())
    }

    fn prologue_step(&mut self, effect: Effect, at: usize, base_before: FramePointer) -> Result<i64, Stop> {
        match effect {
            Effect::PushRegister => self.frame.depth += 8,
            Effect::Reserve(size) => self.frame.depth += size,
            Effect::Release(_) | Effect::RestoreFromFramePointer | Effect::OtherStackChange => {
                return Err(Refusal::UnknownStackChange(at).into());
            }
            Effect::FramePointerAt(displacement) => {
                self.frame.base = FramePointer::At(self.frame.depth - displacement);
                self.start_body(self.frame.base);
            }
            Effect::FramePointerCopy => self.frame.base = FramePointer::At(self.frame.depth),
            Effect::Pop => {
                self.start_body(base_before);
                self.frame.depth -= 8;
            }
            Effect::PushValue | Effect::Jump(_) | Effect::ConditionalJump(_) | Effect::Exit | Effect::Other => {
                let entry = self.start_body(self.frame.base);
                return self.body_step(effect, at, entry);
            }
        }
        Ok(0)
    }

    fn body_step(&mut self, effect: Effect, at: usize, entry: Frame) -> Result<i64, Stop> {
        let mut after = 0;
        match effect {
            Effect::PushRegister | Effect::PushValue => after = 8,
            Effect::Pop => self.frame.depth -= 8,
            Effect::Reserve(size) => after = size,
            Effect::Release(size) => self.frame.depth -= size,
            Effect::FramePointerAt(_) | Effect::FramePointerCopy if matches!(self.phase, Phase::Restored { .. }) => {
                return Err(Refusal::FramePointerAfterRestore(at).into());
            }
            Effect::FramePointerAt(displacement) => self.frame.base = FramePointer::At(self.frame.depth - displacement),
            Effect::FramePointerCopy => self.frame.base = FramePointer::At(self.frame.depth),
            Effect::RestoreFromFramePointer => self.phase = Phase::Restored { entry },
            Effect::OtherStackChange => return Err(Refusal::UnknownStackChange(at).into()),
            Effect::Jump(target) => {
                self.branch(entry, at, target)?;
                match target {
                    Some(target) => self.reach(target, at)?,
                    None if self.frame.depth != entry.depth => return Err(Refusal::FrameDiffersAtBranch(at).into()),
                    None => match self.tables.get(&(at as u64)) {
                        Some(landings) => {
                            for &landing in landings {
                                self.reach(landing, at)?;
                            }
                        }
                        None => self.jump_indirect()?,
                    },
                }
                self.reachable = false;
            }
            Effect::Exit => self.reachable = false,
            Effect::ConditionalJump(target) => {
                self.branch(entry, at, None)?;
                self.reach(target, at)?;
            }
            Effect::Other => {}
        }
        Ok(after)
    }

    fn count_read(
        &mut self,
        ins: &Instruction,
        at: usize,
        base_before: FramePointer,
        constants: Constants,
    ) -> Result<(), Refusal> {
        if !(0..ins.op_count()).any(|operand| ins.op_kind(operand) == OpKind::Memory) {
            return Ok(());
        }
        let below = match ins.memory_base() {
            Register::RSP if matches!(self.phase, Phase::Restored { .. }) => {
                return Err(Refusal::StackReadAfterRestore(at));
            }
            Register::RSP => self.frame.depth,
            Register::RBP => match (base_before, self.landing(base_before)) {
                (_, FramePointer::At(base)) => base,
                (_, FramePointer::Absent | FramePointer::Unreached) => return Ok(()),
                (FramePointer::Mixed, FramePointer::Mixed) => return Err(Refusal::MixedFramePointer(at)),
                (FramePointer::Unreached | FramePointer::Absent | FramePointer::At(_), FramePointer::Mixed) => {
                    return Err(Refusal::IndirectJumpFramePointer(at));
                }
            },
            _ => return Ok(()),
        };
        let indexes = match ins.memory_index() {
            Register::None => Values::one(0),
            index => match constants.get(index) {
                Some(values) => values,
                None if (ins.memory_displacement64() as i64) < below
                    && (ins.memory_base() == Register::RSP
                        || (ins.memory_displacement64() as i64 >= 0
                            && ins.memory_size().size() == 1
                            && ins.memory_index_scale() == 1
                            && below <= self.frame.depth)) =>
                {
                    return Ok(());
                }
                None => return Err(Refusal::IndexedStackRead(at)),
            },
        };
        for &index in indexes.get() {
            let top = index
                .checked_mul(i64::from(ins.memory_index_scale()))
                .and_then(|offset| (ins.memory_displacement64() as i64).checked_add(offset))
                .and_then(|address| address.checked_sub(below))
                .and_then(|address| address.checked_add(ins.memory_size().size().max(1) as i64 - 1))
                .ok_or(Refusal::IndexedStackRead(at))?;
            let first = self.abi.first_stack_argument();
            if top >= first {
                self.highest = self
                    .highest
                    .max(self.abi.registers() + 1 + ((top - first) / 8) as usize);
            }
        }
        Ok(())
    }

    fn saves_into_home_space(&self, ins: &Instruction) -> bool {
        const HOME_SPACE: Range<i64> = 8..0x28;
        let slot = ins.memory_displacement64() as i64 - self.frame.depth;
        self.abi == Abi::Win64
            && ins.code() == Code::Mov_rm64_r64
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_base() == Register::RSP
            && ins.memory_index() == Register::None
            && HOME_SPACE.contains(&slot)
            && HOME_SPACE.contains(&(slot + 7))
            && !self.targets.contains(&ins.ip())
    }

    fn step(&mut self, next: &[Instruction]) -> Result<usize, Stop> {
        let ins = &next[0];
        let at = ins.ip() as usize;
        if ins.is_invalid() {
            return Err(Refusal::Undecodable(at).into());
        }
        if !self.reachable && ins.mnemonic() == Mnemonic::Nop && !self.targets.contains(&ins.ip()) {
            return Ok(1);
        }
        let leaving = leaves_function(ins, &self.function);
        if let Some(target) = calls_inside_function(ins, &self.function) {
            return Err(Refusal::CallInsideFunction { at, target }.into());
        }
        let arrived = self.arriving_constants.get(&ins.ip()).copied();
        let head = self.heads.contains(&ins.ip());
        let assumed = head.then(|| {
            self.assumed
                .get(&ins.ip())
                .copied()
                .unwrap_or_else(Constants::unreached)
        });
        self.constants = match [self.reachable.then_some(self.constants), arrived, assumed]
            .into_iter()
            .flatten()
            .reduce(Constants::merge)
        {
            Some(constants) if !self.unsettled.contains(&ins.ip()) => constants,
            _ => Constants::default(),
        };
        if head {
            self.entered.insert(ins.ip(), self.constants);
        }
        if self.wrap_at == Some(ins.ip()) {
            self.phase = Phase::Prologue;
        }
        match self.phase {
            Phase::Prologue => {
                if let Some(reserved) = reserved_frame(next, self.targets, self.probe)? {
                    self.frame.depth += reserved.size;
                    self.constants = Constants::default();
                    return Ok(reserved.instructions);
                }
                if self.saves_into_home_space(ins) {
                    return Ok(1);
                }
                self.body_start = ins.next_ip();
            }
            Phase::Body { entry } | Phase::Restored { entry } => self.arrive(at, entry)?,
        }
        let base_before = self.frame.base;
        match rbp_write(&mut self.info, ins) {
            RbpWrite::Untouched => {}
            RbpWrite::Replaced => self.frame.base = FramePointer::Absent,
            RbpWrite::Unfollowed => {
                let step = (ins.mnemonic() == Mnemonic::Add
                    && is_register(ins, 0, Register::RBP)
                    && ins.op1_kind() == OpKind::Register)
                    .then(|| self.constants.get(ins.op1_register()))
                    .flatten();
                match (self.landing(base_before), step.as_ref().map(Values::get)) {
                    (FramePointer::Absent | FramePointer::Unreached, _) => {}
                    (FramePointer::At(base), Some(&[step])) => self.frame.base = FramePointer::At(base - step),
                    _ => return Err(Refusal::UnfollowedFramePointerWrite(at).into()),
                }
            }
        }
        let constants = self.constants;
        self.constants = constants.after(self.abi, &mut self.info, ins);
        self.written = if ins.mnemonic() == Mnemonic::Call {
            u16::MAX
        } else {
            self.info
                .info(ins)
                .used_registers()
                .iter()
                .filter(|used| {
                    matches!(used.access(), OpAccess::Write | OpAccess::ReadWrite)
                        && used.register().is_gpr()
                        && matches!(used.register().size(), 4 | 8)
                })
                .fold(self.written, |written, used| {
                    written | 1 << used.register().full_register().number()
                })
        };
        let framed = self.frame.depth != 0 || matches!(self.phase, Phase::Restored { .. });
        let unknown_tail = SYSV_ARGUMENTS
            .iter()
            .position(|&register| is_register(ins, 0, register))
            .filter(|_| self.abi == Abi::SysV && ins.code() == Code::Jmp_rm64);
        let effect = match leaving.filter(|&target| !framed || !self.starts.contains(&(target as u64))) {
            // The jump register holds no argument, so the target takes only those below it and none on the stack.
            None if !framed
                && unknown_tail.is_some_and(|index| {
                    SYSV_ARGUMENTS[..index]
                        .iter()
                        .all(|register| self.written & 1 << register.number() != 0)
                }) =>
            {
                Effect::Exit
            }
            Some(target) => {
                let slots = (!framed)
                    .then(|| (self.tail)(target))
                    .flatten()
                    .ok_or(Refusal::TailJump { at, target })?;
                self.highest = self.highest.max(slots);
                if ins.mnemonic() == Mnemonic::Jmp {
                    Effect::Exit
                } else {
                    Effect::Other
                }
            }
            None => {
                let slot = ins.ip_rel_memory_address() as usize;
                let through_slot = (!framed && ins.is_jmp_near_indirect() && ins.is_ip_rel_memory_operand())
                    .then(|| {
                        Some((self.table)(slot)? as u32 as usize | ((self.table)(slot + 4)? as u32 as usize) << 32)
                    })
                    .flatten()
                    .filter(|target| !self.function.contains(target))
                    .and_then(|target| (self.tail)(target));
                match through_slot {
                    Some(slots) => {
                        self.highest = self.highest.max(slots);
                        Effect::Exit
                    }
                    None => effect(ins),
                }
            }
        };
        let conditional = matches!(effect, Effect::ConditionalJump(_));
        let falling = self.constants;
        if conditional {
            self.constants = falling.branched(constants.compared, ins, true);
        }
        let after = match self.phase {
            // CET's endbr64 comes before the pushes.
            Phase::Prologue if ins.mnemonic() == Mnemonic::Endbr64 => 0,
            Phase::Prologue => self.prologue_step(effect, at, base_before)?,
            Phase::Body { entry } | Phase::Restored { entry } => self.body_step(effect, at, entry)?,
        };
        if conditional {
            self.constants = falling.branched(constants.compared, ins, false);
        }
        if self.frame.depth < 0 {
            return Err(Refusal::FrameUnderflow(at).into());
        }
        self.count_read(ins, at, base_before, constants)?;
        self.frame.depth += after;
        Ok(1)
    }
}

struct Arm64Reader<'a, 'b> {
    function: Range<usize>,
    targets: HashSet<usize>,
    probe: &'a dyn Fn(usize) -> bool,
    outlined: &'a dyn Fn(usize) -> Option<&'b [u8]>,
    tail: &'a dyn Fn(usize) -> Option<usize>,
    phase: Phase,
    frame: Frame,
    highest: usize,
}

impl Arm64Reader<'_, '_> {
    // True when `target` is an LLVM machine-outlined epilogue: only callee-saved restores
    // from below the entry stack pointer, releasing `sp` to depth 0, ending in `ret`.
    fn is_outlined_epilogue(&self, mut target: usize, mut depth: i64) -> bool {
        // Follow linker branch islands (`b target`) used when outlined epilogues sit >128 MiB away.
        for _ in 0..2 {
            let Some(head) = (self.outlined)(target) else {
                return false;
            };
            if head.len() < 4 {
                return false;
            }
            let word = u32::from_le_bytes(head[..4].try_into().unwrap());
            if let Ins::B(hop) = arm64::decode(word, target) {
                target = hop;
            } else {
                break;
            }
        }
        let Some(bytes) = (self.outlined)(target) else {
            return false;
        };
        if bytes.is_empty() || bytes.len() % 4 != 0 {
            return false;
        }
        for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let at = target + i * 4;
            let word = u32::from_le_bytes(*chunk);
            match arm64::decode(word, at) {
                Ins::Load {
                    rn: 31,
                    offset,
                    size,
                    mode: Addressing::Offset,
                    ..
                } => {
                    if offset - depth + i64::from(size) > 0 {
                        return false;
                    }
                }
                Ins::LoadPair {
                    rn: 31,
                    offset,
                    size,
                    mode: Addressing::Offset,
                    ..
                } => {
                    if offset - depth + i64::from(size) * 2 > 0 {
                        return false;
                    }
                }
                Ins::Load {
                    rn: 31,
                    offset,
                    size,
                    mode: Addressing::PostIndex,
                    ..
                } if offset > 0 => {
                    if -depth + i64::from(size) > 0 {
                        return false;
                    }
                    depth -= offset;
                    if depth < 0 {
                        return false;
                    }
                }
                Ins::LoadPair {
                    rn: 31,
                    offset,
                    size,
                    mode: Addressing::PostIndex,
                    ..
                } if offset > 0 => {
                    if -depth + i64::from(size) * 2 > 0 {
                        return false;
                    }
                    depth -= offset;
                    if depth < 0 {
                        return false;
                    }
                }
                Ins::Add {
                    rd: 31,
                    rn: 31,
                    imm,
                    flags: false,
                } if imm > 0 => {
                    depth -= imm;
                    if depth < 0 {
                        return false;
                    }
                }
                Ins::Ret => return depth == 0,
                _ => return false,
            }
        }
        false
    }
    fn start_body(&mut self, base: FramePointer) {
        self.phase = Phase::Body {
            entry: Frame {
                depth: self.frame.depth,
                base,
            },
        };
    }

    fn back_to_body(&mut self, entry: Frame) {
        self.frame = entry;
        self.phase = Phase::Body { entry };
    }

    fn branch(&self, entry: Frame, at: usize) -> Result<(), Refusal> {
        if self.frame.depth == entry.depth {
            Ok(())
        } else {
            Err(Refusal::FrameDiffersAtBranch(at))
        }
    }

    fn count_access(
        &mut self,
        rn: u8,
        offset: i64,
        bytes: i64,
        at: usize,
        base_before: FramePointer,
    ) -> Result<(), Refusal> {
        let below = match rn {
            31 if matches!(self.phase, Phase::Restored { .. }) => return Err(Refusal::StackReadAfterRestore(at)),
            31 => self.frame.depth,
            29 => match base_before {
                FramePointer::At(base) => base,
                FramePointer::Absent | FramePointer::Unreached => return Ok(()),
                FramePointer::Mixed => return Err(Refusal::MixedFramePointer(at)),
            },
            _ => return Ok(()),
        };
        let top = offset - below + bytes.max(1) - 1;
        if top >= 0 {
            self.highest = self.highest.max(8 + 1 + (top / 8) as usize);
        }
        Ok(())
    }

    fn check_memory(&mut self, ins: Ins, at: usize, base_before: FramePointer) -> Result<(), Refusal> {
        match ins {
            Ins::Load {
                rn, offset, size, mode, ..
            }
            | Ins::Store {
                rn, offset, size, mode, ..
            } => {
                let effective = match mode {
                    Addressing::PostIndex => 0,
                    Addressing::Offset | Addressing::PreIndex => offset,
                };
                self.count_access(rn, effective, i64::from(size), at, base_before)
            }
            Ins::LoadPair {
                rn, offset, size, mode, ..
            }
            | Ins::StorePair {
                rn, offset, size, mode, ..
            } => {
                let effective = match mode {
                    Addressing::PostIndex => 0,
                    Addressing::Offset | Addressing::PreIndex => offset,
                };
                self.count_access(rn, effective, i64::from(size) * 2, at, base_before)
            }
            Ins::LoadIndexed { rn, .. } | Ins::StoreIndexed { rn, .. } => {
                if rn == 31 || (rn == 29 && !matches!(base_before, FramePointer::Absent)) {
                    return Err(Refusal::IndexedStackRead(at));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // Recognizes Darwin arm64 `___chkstk_darwin` stack probe sequences in the prologue:
    //   mov w9/x9, #size; [movk x9, ...]; (adrp x16, got; ldr x16, [x16, off]; blr x16 | bl stub); [sub sp, sp, x9]
    fn darwin_probe(&self, next: &[(usize, u32, Ins)]) -> Result<Option<Reserved>, Refusal> {
        let Some(&(_, _, Ins::Mov { rd: 9, imm })) = next.first() else {
            return Ok(None);
        };
        let mut size = imm;
        let mut i = 1;
        while let Some(&(
            _,
            _,
            Ins::Movk {
                rd: 9,
                imm: part,
                shift,
            },
        )) = next.get(i)
        {
            size = (size & !(0xffffu64 << shift)) | (u64::from(part) << shift);
            i += 1;
        }
        let (call_at, target, after_call) = match next.get(i..) {
            Some(
                [
                    (_, _, Ins::Adrp { rd: 16, page }),
                    (
                        _,
                        _,
                        Ins::Load {
                            rt: 16,
                            rn: 16,
                            offset,
                            mode: Addressing::Offset,
                            simd: false,
                            ..
                        },
                    ),
                    (at, _, Ins::Blr(16)),
                    ..,
                ],
            ) if *offset >= 0 => (*at, page.wrapping_add(*offset as usize), i + 3),
            Some([(at, _, Ins::Bl(target)), ..]) => (*at, *target, i + 1),
            _ => return Ok(None),
        };
        let is_sub_sp = matches!(
            next.get(after_call),
            Some((
                _,
                _,
                Ins::AddReg {
                    rd: 31,
                    rn: 31,
                    rm: 9,
                    sub: true,
                    flags: false,
                    extended: true,
                }
            ))
        );
        let is_probe = (self.probe)(target);
        if !is_probe {
            if is_sub_sp {
                return Err(Refusal::NotStackProbe { at: call_at, target });
            }
            return Ok(None);
        }
        let (reserved_size, count) = if is_sub_sp {
            (size as i64, after_call + 1)
        } else {
            // Darwin's ___chkstk_darwin probes pages without moving sp; the following `sub sp, sp, #imm` does.
            (0, after_call)
        };
        if next[1..count].iter().any(|&(at, _, _)| self.targets.contains(&at)) {
            return Ok(None);
        }
        Ok(Some(Reserved {
            size: reserved_size,
            instructions: count,
        }))
    }

    // Recognizes LLVM AArch64 machine-outlined prologues:
    //   mov xTmp, x30; bl OUTLINED; mov x30, xTmp
    // where OUTLINED only decrements sp / saves callee-saved registers and returns.
    fn outlined_prologue(&self, next: &[(usize, u32, Ins)]) -> Option<Reserved> {
        let [
            (_, _, Ins::MovReg { rd: tmp, rm: 30 }),
            (_, _, Ins::Bl(target)),
            (_, _, Ins::MovReg { rd: 30, rm: tmp2 }),
            ..,
        ] = next
        else {
            return None;
        };
        if tmp != tmp2 || self.targets.contains(&next[1].0) || self.targets.contains(&next[2].0) {
            return None;
        }
        let mut target = *target;
        for _ in 0..2 {
            let head = (self.outlined)(target)?;
            if head.len() < 4 {
                return None;
            }
            let word = u32::from_le_bytes(head[..4].try_into().unwrap());
            if let Ins::B(hop) = arm64::decode(word, target) {
                target = hop;
            } else {
                break;
            }
        }
        let bytes = (self.outlined)(target)?;
        let mut reserved = 0i64;
        for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let pc = target + i * 4;
            let word = u32::from_le_bytes(*chunk);
            match arm64::decode(word, pc) {
                Ins::Add {
                    rd: 31,
                    rn: 31,
                    imm,
                    flags: false,
                } if imm < 0 => reserved += -imm,
                Ins::Store {
                    rn: 31,
                    offset,
                    mode: Addressing::PreIndex,
                    ..
                }
                | Ins::StorePair {
                    rn: 31,
                    offset,
                    mode: Addressing::PreIndex,
                    ..
                } if offset < 0 => reserved += -offset,
                Ins::Store {
                    rn: 31,
                    offset,
                    mode: Addressing::Offset,
                    ..
                }
                | Ins::StorePair {
                    rn: 31,
                    offset,
                    mode: Addressing::Offset,
                    ..
                } if offset >= 0 => {}
                Ins::Ret => {
                    return Some(Reserved {
                        size: reserved,
                        instructions: 3,
                    });
                }
                _ => return None,
            }
        }
        None
    }

    fn step(&mut self, next: &[(usize, u32, Ins)]) -> Result<usize, Refusal> {
        let (at, word, ins) = next[0];
        if matches!(ins, Ins::Udf) {
            return Err(Refusal::Undecodable(at));
        }
        match ins {
            Ins::B(target) if !self.function.contains(&target) => {
                if let Phase::Body { entry } | Phase::Restored { entry } = self.phase
                    && self.is_outlined_epilogue(target, self.frame.depth)
                {
                    self.back_to_body(entry);
                    return Ok(1);
                }
                if let Phase::Body { entry } = self.phase
                    && self.frame.depth == 0
                    && let Some(slots) = (self.tail)(target)
                {
                    self.highest = self.highest.max(slots);
                    self.back_to_body(entry);
                    return Ok(1);
                }
                return Err(Refusal::TailJump { at, target });
            }
            Ins::BCond { target, .. } | Ins::Cbz { target, .. } | Ins::Tbz { target, .. }
                if !self.function.contains(&target) =>
            {
                return Err(Refusal::TailJump { at, target });
            }
            _ => {}
        }

        if matches!(self.phase, Phase::Prologue) {
            if let Some(reserved) = self.outlined_prologue(next) {
                self.frame.depth += reserved.size;
                return Ok(reserved.instructions);
            }
            if let [
                (_, _, Ins::Mov { rd: 15, imm }),
                (call, _, Ins::Bl(target)),
                (
                    sub,
                    word,
                    Ins::AddReg {
                        rd: 31,
                        rn: 31,
                        rm: 15,
                        sub: true,
                        flags: false,
                        extended: true,
                    },
                ),
                ..,
            ] = next
                && (word >> 10) & 63 == 0b011100
                && *imm <= u16::MAX as u64
                && !self.targets.contains(call)
                && !self.targets.contains(sub)
                && (self.probe)(*target)
            {
                self.frame.depth += (*imm as i64) << 4;
                return Ok(3);
            }
            if let Some(reserved) = self.darwin_probe(next)? {
                self.frame.depth += reserved.size;
                return Ok(reserved.instructions);
            }
            if self.targets.contains(&at) {
                self.start_body(self.frame.base);
            } else {
                match ins {
                    Ins::Add {
                        rd: 31,
                        rn: 31,
                        imm,
                        flags: false,
                    } if imm < 0 => {
                        self.frame.depth += -imm;
                        return Ok(1);
                    }
                    Ins::Store {
                        rn: 31,
                        offset,
                        mode: Addressing::PreIndex,
                        ..
                    }
                    | Ins::StorePair {
                        rn: 31,
                        offset,
                        mode: Addressing::PreIndex,
                        ..
                    } if offset < 0 => {
                        let base_before = self.frame.base;
                        self.check_memory(ins, at, base_before)?;
                        self.frame.depth += -offset;
                        return Ok(1);
                    }
                    Ins::Store {
                        rn: 31,
                        mode: Addressing::Offset,
                        ..
                    }
                    | Ins::StorePair {
                        rn: 31,
                        mode: Addressing::Offset,
                        ..
                    } => {
                        let base_before = self.frame.base;
                        self.check_memory(ins, at, base_before)?;
                        return Ok(1);
                    }
                    Ins::Add {
                        rd: 29,
                        rn: 31,
                        imm,
                        flags: false,
                    } => {
                        self.frame.base = FramePointer::At(self.frame.depth - imm);
                        return Ok(1);
                    }
                    Ins::Load {
                        rt: 31,
                        rn: 31,
                        offset,
                        mode: Addressing::PostIndex,
                        simd: false,
                        ..
                    } if offset < 0 && self.frame.depth >= 8 => {
                        self.frame.depth -= offset;
                        return Ok(1);
                    }
                    Ins::Load {
                        rt: 31,
                        rn: 31,
                        offset: 0,
                        mode: Addressing::Offset,
                        simd: false,
                        ..
                    } => return Ok(1),
                    Ins::Add {
                        rd: 31,
                        rn: 31,
                        imm,
                        flags: false,
                    } if imm >= 0 => {
                        self.start_body(self.frame.base);
                    }
                    _ if arm64::writes_sp(word) => return Err(Refusal::UnknownStackChange(at)),
                    _ => self.start_body(self.frame.base),
                }
            }
        }

        let entry = match self.phase {
            Phase::Body { entry } | Phase::Restored { entry } => entry,
            Phase::Prologue => unreachable!(),
        };
        if self.targets.contains(&at) {
            self.branch(entry, at)?;
            self.back_to_body(entry);
        }
        let base_before = self.frame.base;
        if arm64::writes_gpr(word, 29) {
            self.frame.base = FramePointer::Absent;
        }

        // Pre-index on SP updates depth before memory access; post-index updates after.
        let mut after = 0i64;
        match ins {
            Ins::Add {
                rd: 31,
                rn: 31,
                imm,
                flags: false,
            } => {
                if imm < 0 {
                    after = -imm;
                } else {
                    self.frame.depth -= imm;
                }
            }
            Ins::Add {
                rd: 31,
                rn: 29,
                imm,
                flags: false,
            } => match base_before {
                FramePointer::At(base) => self.frame.depth = base - imm,
                FramePointer::Unreached | FramePointer::Absent | FramePointer::Mixed => {
                    self.phase = Phase::Restored { entry }
                }
            },
            Ins::Add {
                rd: 29,
                rn: 31,
                imm,
                flags: false,
            } => {
                self.frame.base = FramePointer::At(self.frame.depth - imm);
            }
            Ins::Load {
                rn: 31,
                offset,
                mode: Addressing::PreIndex,
                ..
            }
            | Ins::Store {
                rn: 31,
                offset,
                mode: Addressing::PreIndex,
                ..
            }
            | Ins::LoadPair {
                rn: 31,
                offset,
                mode: Addressing::PreIndex,
                ..
            }
            | Ins::StorePair {
                rn: 31,
                offset,
                mode: Addressing::PreIndex,
                ..
            } => {
                after = -offset;
            }
            Ins::Load {
                rn: 31,
                offset,
                mode: Addressing::PostIndex,
                ..
            }
            | Ins::Store {
                rn: 31,
                offset,
                mode: Addressing::PostIndex,
                ..
            }
            | Ins::LoadPair {
                rn: 31,
                offset,
                mode: Addressing::PostIndex,
                ..
            }
            | Ins::StorePair {
                rn: 31,
                offset,
                mode: Addressing::PostIndex,
                ..
            } => {
                after = -offset;
            }
            _ if arm64::writes_sp(word) => return Err(Refusal::UnknownStackChange(at)),
            Ins::B(_) | Ins::Br(_) => {
                self.branch(entry, at)?;
                self.back_to_body(entry);
            }
            Ins::BCond { .. } | Ins::Cbz { .. } | Ins::Tbz { .. } => {
                self.branch(entry, at)?;
            }
            Ins::Ret | Ins::Brk => {
                self.back_to_body(entry);
            }
            _ => {}
        }

        if self.frame.depth < 0 {
            return Err(Refusal::FrameUnderflow(at));
        }
        self.check_memory(ins, at, base_before)?;
        self.frame.depth += after;
        if self.frame.depth < 0 {
            return Err(Refusal::FrameUnderflow(at));
        }
        Ok(1)
    }
}

fn read_arm64<'a>(
    code: &[u8],
    start: usize,
    probe: impl Fn(usize) -> bool,
    outlined: impl Fn(usize) -> Option<&'a [u8]>,
    tail: &dyn Fn(usize) -> Option<usize>,
) -> Result<usize, Refusal> {
    if !code.len().is_multiple_of(4) {
        return Err(Refusal::Undecodable(start + (code.len() & !3)));
    }
    let function = start..start + code.len();
    let instructions: Vec<(usize, u32, Ins)> = code
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            let at = start + i * 4;
            let word = u32::from_le_bytes(*bytes);
            (at, word, arm64::decode(word, at))
        })
        .collect();
    let targets: HashSet<usize> = instructions
        .iter()
        .filter_map(|&(_, _, ins)| match ins {
            Ins::B(target) | Ins::BCond { target, .. } | Ins::Cbz { target, .. } | Ins::Tbz { target, .. }
                if function.contains(&target) =>
            {
                Some(target)
            }
            _ => None,
        })
        .collect();
    let mut reader = Arm64Reader {
        function,
        targets,
        probe: &probe,
        outlined: &outlined,
        tail,
        phase: Phase::Prologue,
        frame: Frame {
            depth: 0,
            base: FramePointer::Absent,
        },
        highest: 8,
    };
    let mut index = 0;
    while index < instructions.len() {
        index += reader.step(&instructions[index..])?;
    }
    Ok(reader.highest)
}

#[cfg(test)]
pub fn read(code: &[u8], start: usize, abi: Abi, probe: impl Fn(usize) -> bool) -> Result<usize, Refusal> {
    if abi == Abi::Arm64 {
        return read_arm64(code, start, probe, |_| None, &|_| None);
    }
    read_x86(code, start, &[], abi, &probe, &|_| None, &|_| None)
}

fn read_x86(
    code: &[u8],
    start: usize,
    cold: &[(usize, &[u8])],
    abi: Abi,
    probe: &dyn Fn(usize) -> bool,
    table: &dyn Fn(usize) -> Option<i32>,
    tail: &dyn Fn(usize) -> Option<usize>,
) -> Result<usize, Refusal> {
    let mut instructions: Vec<Instruction> = Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();
    for &(at, part) in cold {
        instructions.extend(Decoder::with_ip(64, part, at as u64, DecoderOptions::NONE));
    }
    let mut targets: HashSet<u64> = instructions
        .iter()
        .filter(|ins| ins.op0_kind() == OpKind::NearBranch64 && ins.mnemonic() != Mnemonic::Call)
        .map(|ins| ins.near_branch_target())
        .collect();
    let mut guarded = false;
    let mut wrap_at = None;
    for ins in instructions.iter().take_while(|ins| !targets.contains(&ins.ip())) {
        match effect(ins) {
            Effect::ConditionalJump(_) => guarded = true,
            Effect::PushRegister if guarded => {
                wrap_at = Some(ins.ip());
                break;
            }
            Effect::Other if ins.mnemonic() != Mnemonic::Call => {}
            _ => break,
        }
    }
    let starts: HashSet<u64> = instructions.iter().map(Instruction::ip).collect();
    let mut heads: HashSet<u64> = instructions
        .iter()
        .filter(|ins| ins.mnemonic() != Mnemonic::Call && branch_target(ins).is_some_and(|target| target <= ins.ip()))
        .map(Instruction::near_branch_target)
        .collect();
    let mut unsettled = HashSet::new();
    if !instructions
        .iter()
        .any(|ins| ins.memory_index() != Register::None && matches!(ins.memory_base(), Register::RSP | Register::RBP))
    {
        unsettled = std::mem::take(&mut heads);
    }
    let mut tables = HashMap::new();
    let mut info = InstructionInfoFactory::new();
    for (at, jump) in instructions.iter().enumerate() {
        if !jump.is_jmp_near_indirect() {
            continue;
        }
        let gap = instructions[..at]
            .iter()
            .rev()
            .take(TABLE_GAP)
            .take_while(|ins| {
                ins.flow_control() == FlowControl::Next
                    && !targets.contains(&ins.ip())
                    && !info.info(ins).used_registers().iter().any(|used| {
                        used.register().full_register() == jump.op0_register().full_register()
                            && matches!(
                                used.access(),
                                OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                            )
                    })
            })
            .count();
        let base = match (at - gap).checked_sub(3).map(|from| &instructions[from..at - gap]) {
            Some([lea, load, add])
                if lea.code() == Code::Lea_r64_m
                    && lea.memory_base() == Register::RIP
                    && load.code() == Code::Movsxd_r64_rm32
                    && load.memory_base() == lea.op0_register()
                    && load.memory_index_scale() == 4
                    && load.memory_displacement64() == 0
                    && add.mnemonic() == Mnemonic::Add
                    && is_register(add, 0, load.op0_register())
                    && is_register(add, 1, lea.op0_register())
                    && is_register(jump, 0, load.op0_register()) =>
            {
                lea.memory_displacement64()
            }
            _ => {
                unsettled.clone_from(&starts);
                break;
            }
        };
        let landings: Vec<u64> = (0..TABLE_ENTRIES)
            .map_while(|entry| {
                let landing = base.wrapping_add_signed(table(base as usize + entry * 4)?.into());
                starts.contains(&landing).then_some(landing)
            })
            .collect();
        if landings.len() == TABLE_ENTRIES {
            unsettled.clone_from(&starts);
            break;
        }
        targets.extend(&landings);
        tables.insert(jump.ip(), landings.clone());
        unsettled.extend(landings);
    }
    let pops = instructions
        .iter()
        .filter(|ins| {
            ins.mnemonic() == Mnemonic::Pop && ins.op0_kind() == OpKind::Register && !is_register(ins, 0, Register::RSP)
        })
        .map(Instruction::ip)
        .collect();
    let mut bases = HashMap::new();
    let mut indirect = None;
    let mut assumed = HashMap::new();
    let mut passes = 0;
    loop {
        let mut reader = Reader {
            abi,
            function: start..start + code.len(),
            targets: &targets,
            starts: &starts,
            pops: &pops,
            bases: &bases,
            unsettled: &unsettled,
            heads: &heads,
            tables: &tables,
            assumed: &assumed,
            indirect,
            probe,
            table,
            tail,
            wrap_at,
            info: InstructionInfoFactory::new(),
            phase: Phase::Prologue,
            frame: Frame {
                depth: 0,
                base: FramePointer::Absent,
            },
            constants: Constants::default(),
            body_start: start as u64,
            arriving: HashMap::new(),
            arriving_constants: HashMap::new(),
            entered: HashMap::new(),
            depths: HashMap::new(),
            reachable: true,
            written: 0,
            highest: abi.registers(),
        };
        let mut index = 0;
        let stop = loop {
            if index == instructions.len() {
                break None;
            }
            if cold.iter().any(|&(at, _)| at as u64 == instructions[index].ip()) {
                reader.reachable = false;
            }
            match reader.step(&instructions[index..]) {
                Ok(taken) => index += taken,
                Err(stop) => break Some(stop),
            }
        };
        match stop {
            None => {
                let mut settled = true;
                let seen: HashMap<u64, Constants> = reader
                    .entered
                    .iter()
                    .map(|(&head, &entered)| {
                        let seen = reader
                            .arriving_constants
                            .get(&head)
                            .map_or(entered, |&arrived| entered.merge(arrived));
                        settled &= entered.covers(&seen);
                        (head, seen)
                    })
                    .collect();
                if settled {
                    return Ok(reader.highest);
                }
                passes += 1;
                assumed = if passes < PASSES {
                    seen
                } else {
                    seen.into_keys().map(|head| (head, Constants::default())).collect()
                };
            }
            Some(Stop::Refused(refusal)) => return Err(refusal),
            Some(Stop::Mixed(target, base)) => {
                let known = bases.entry(target).or_insert(FramePointer::Unreached);
                let merged = known.merge(base);
                if merged == *known {
                    return Err(Refusal::UnsettledFramePointer(target as usize));
                }
                *known = merged;
            }
            Some(Stop::Indirect(landing)) => indirect = Some(landing),
        }
    }
}

fn compare(found: usize, forwarded: usize, abi: Abi) -> Result<(), Refusal> {
    match found.cmp(&forwarded.max(abi.registers())) {
        Ordering::Equal => Ok(()),
        Ordering::Less => Err(Refusal::Fewer { found, forwarded }),
        Ordering::Greater => Err(Refusal::More { found, forwarded }),
    }
}

#[cfg(test)]
pub fn check(
    code: &[u8],
    start: usize,
    forwarded: usize,
    abi: Abi,
    probe: impl Fn(usize) -> bool,
) -> Result<(), Refusal> {
    compare(read(code, start, abi, probe)?, forwarded, abi)
}

// Up to the ABI's register count this only proves the target reads no stack argument.
pub fn forwards(image: &Image, target: usize, forwarded: usize) -> Result<(), Refusal> {
    let abi = abi(image)?;
    let (start, end) = image
        .function_bounds(target)
        .filter(|&(start, _)| start == target)
        .ok_or(Refusal::NotAFunctionStart(target))?;
    compare(slots(image, abi, start, end, TAIL_HOPS, &[])?, forwarded, abi)
}

/// Checks a semantically located entry, including an x86 leaf without unwind metadata.
pub fn forwards_leaf(image: &Image, target: usize, forwarded: usize) -> Result<(), Refusal> {
    if image.function_bounds(target).is_some() {
        return forwards(image, target, forwarded);
    }
    let abi = abi(image)?;
    if abi == Abi::Arm64
        && let Some(word) = image.read(target, 4).and_then(|bytes| bytes.try_into().ok())
        && let Ins::B(entry) = arm64::decode(u32::from_le_bytes(word), target)
    {
        return forwards(image, entry, forwarded);
    }
    let end = (abi != Abi::Arm64)
        .then(|| x86_leaf_end(image, target))
        .flatten()
        .ok_or(Refusal::NotAFunctionStart(target))?;
    compare(slots(image, abi, target, end, TAIL_HOPS, &[])?, forwarded, abi)
}

fn x86_leaf_end(image: &Image, to: usize) -> Option<usize> {
    let mut furthest = to as u64;
    let mut end = None;
    for ins in Decoder::with_ip(64, image.read(to, LEAF_BYTES)?, to as u64, DecoderOptions::NONE) {
        if ins.is_invalid() || image.function_bounds(ins.ip() as usize).is_some() {
            return None;
        }
        let effect = effect(&ins);
        match effect {
            Effect::Jump(None) => return None,
            Effect::Jump(Some(target)) | Effect::ConditionalJump(target)
                if target > ins.ip() && image.function_bounds(target as usize).is_none() =>
            {
                furthest = furthest.max(target);
            }
            _ => {}
        }
        if matches!(effect, Effect::Jump(_) | Effect::Exit) && ins.next_ip() > furthest {
            end = Some(ins.next_ip() as usize);
            break;
        }
    }
    end
}

fn slots<'a>(
    image: &'a Image,
    abi: Abi,
    start: usize,
    end: usize,
    hops: usize,
    cold: &[(usize, &'a [u8])],
) -> Result<usize, Refusal> {
    let code = image.read(start, end - start).ok_or(Refusal::OutsideImage)?;
    let probe = stack_probe(image, abi);
    if abi == Abi::Arm64 {
        if let Some(&word) = code.as_chunks::<4>().0.first()
            && code.len() == 4
            && let Ins::B(to) = arm64::decode(u32::from_le_bytes(word), start)
            && let Some(hops) = hops.checked_sub(1)
            && let Some((_, end)) = image.function_bounds(to).filter(|&(from, _)| from == to)
        {
            return slots(image, abi, to, end, hops, &[]);
        }
        let code_range = image.code().map(|c| c.base..c.base + c.size);
        let outlined = |at: usize| {
            let range = code_range.as_ref()?;
            if !range.contains(&at) {
                return None;
            }
            let max = (range.end - at).min(64);
            image.read(at, max)
        };
        return read_arm64(code, start, probe, outlined, &|to| {
            let (_, end) = image.function_bounds(to).filter(|&(from, _)| from == to)?;
            slots(image, abi, to, end, hops.checked_sub(1)?, &[]).ok()
        });
    }
    match read_x86(
        code,
        start,
        cold,
        abi,
        &probe,
        &|at| Some(i32::from_le_bytes(image.read(at, 4)?.try_into().ok()?)),
        &|to| {
            let hops = hops.checked_sub(1)?;
            let end = match image.function_bounds(to) {
                Some((start, end)) => (start == to).then_some(end)?,
                None => x86_leaf_end(image, to)?,
            };
            slots(image, abi, to, end, hops, &[]).ok()
        },
    ) {
        Err(Refusal::TailJump { at, target })
            if target >= end && cold.len() < TAIL_HOPS && cold.iter().all(|&(from, _)| from != target) =>
        {
            let part = image
                .function_bounds(target)
                .filter(|&(from, _)| from == target)
                .and_then(|(_, to)| image.read(target, to - target))
                .ok_or(Refusal::TailJump { at, target })?;
            let mut cold = cold.to_vec();
            cold.push((target, part));
            cold.sort_unstable_by_key(|&(from, _)| from);
            slots(image, abi, start, end, hops, &cold)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::{Abi, Refusal, check, read, read_arm64, read_x86};

    fn no_probe(_: usize) -> bool {
        false
    }

    const PROLOGUE: [u8; 11] = [0x55, 0x56, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x6C, 0x24, 0x20];
    const EPILOGUE: [u8; 7] = [0x48, 0x83, 0xC4, 0x28, 0x5E, 0x5D, 0xC3];

    fn entry_reading(body: &[u8]) -> Vec<u8> {
        [&PROLOGUE[..], body, &EPILOGUE[..]].concat()
    }

    #[test]
    fn accepts_an_entry_reading_six_arguments() {
        let code = entry_reading(&[0x0F, 0x10, 0x45, 0x40]);
        assert_eq!(read(&code, 0x1000, Abi::Win64, no_probe), Ok(6));
        assert_eq!(check(&code, 0x1000, 6, Abi::Win64, no_probe), Ok(()));
    }

    #[test]
    fn refuses_an_entry_reading_five_arguments() {
        let code = entry_reading(&[0x48, 0x8B, 0x4D, 0x40]);
        assert_eq!(
            check(&code, 0x1000, 6, Abi::Win64, no_probe),
            Err(Refusal::Fewer { found: 5, forwarded: 6 })
        );
    }

    #[test]
    fn refuses_an_entry_reading_seven_arguments() {
        let code = entry_reading(&[0x0F, 0x10, 0x45, 0x40, 0x48, 0x8B, 0x54, 0x24, 0x70]);
        assert_eq!(
            check(&code, 0x1000, 6, Abi::Win64, no_probe),
            Err(Refusal::More { found: 7, forwarded: 6 })
        );
    }

    #[test]
    fn a_pushed_immediate_popped_into_a_register_is_a_move() {
        let code = entry_reading(&[0x6A, 0x0B, 0x41, 0x58, 0x48, 0x8B, 0x4D, 0x40]);
        assert_eq!(read(&code, 0x1000, Abi::Win64, no_probe), Ok(5));
        let kept = entry_reading(&[0x6A, 0x0B, 0x48, 0x8B, 0x44, 0x24, 0x68]);
        assert_eq!(read(&kept, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn pushes_and_releases_in_the_body_move_the_stack_pointer() {
        let pushed = entry_reading(&[
            0x50, 0x48, 0x8B, 0x44, 0x24, 0x68, 0x48, 0x83, 0xC4, 0x08, 0x48, 0x8B, 0x44, 0x24, 0x60,
        ]);
        assert_eq!(read(&pushed, 0x1000, Abi::Win64, no_probe), Ok(5));
        let reserved = entry_reading(&[0x48, 0x83, 0xEC, 0x10, 0x48, 0x8B, 0x44, 0x24, 0x70]);
        assert_eq!(read(&reserved, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn refuses_a_branch_while_a_value_is_pushed() {
        let body = 0x1000 + PROLOGUE.len();
        for (code, at) in [
            (&[0x6A, 0x01, 0x74, 0x00][..], body + 2),
            (&[0x6A, 0x01, 0xEB, 0x00], body + 2),
            (&[0x50, 0x74, 0x00], body + 1),
            (&[0x74, 0x01, 0x50, 0x48, 0x8B, 0x44, 0x24, 0x70], body + 3),
            (&[0x74, 0x02, 0x6A, 0x01, 0x59], body + 4),
            (&[0x6A, 0x01, 0x74, 0x00, 0x58], body + 2),
            (&[0x6A, 0x01, 0x6A, 0x02, 0xEB, 0x00, 0x58, 0x59], body + 4),
            (&[0x74, 0x04, 0x6A, 0x01, 0xEB, 0x01, 0x90, 0x58], body + 7),
            (&[0x74, 0x04, 0x58, 0x50, 0xEB, 0x04, 0x6A, 0x01, 0xEB, 0xF8], body + 8),
        ] {
            assert_eq!(
                read(&entry_reading(code), 0x1000, Abi::Win64, no_probe),
                Err(Refusal::FrameDiffersAtBranch(at)),
                "{code:02X?}"
            );
        }
    }

    #[test]
    fn a_constant_pushed_on_each_path_and_popped_where_they_meet_keeps_the_frame() {
        let code = entry_reading(&[
            0x85, 0xC9, 0x74, 0x04, 0x6A, 0x01, 0xEB, 0x02, 0x6A, 0xFF, 0x58, 0x48, 0x8B, 0x44, 0x24, 0x60,
        ]);
        assert_eq!(read(&code, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn a_return_puts_the_body_frame_back() {
        let early = entry_reading(&[0x48, 0x83, 0xC4, 0x28, 0x5E, 0x5D, 0xC3, 0x48, 0x8B, 0x45, 0x40]);
        assert_eq!(read(&early, 0x1000, Abi::Win64, no_probe), Ok(5));
        let early_rsp = entry_reading(&[0x48, 0x83, 0xC4, 0x28, 0x5E, 0x5D, 0xC3, 0x48, 0x8B, 0x44, 0x24, 0x60]);
        assert_eq!(read(&early_rsp, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn a_register_only_entry_forwards_up_to_four() {
        let code = entry_reading(&[0x48, 0x8B, 0x45, 0x00]);
        assert_eq!(read(&code, 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(check(&code, 0x1000, 2, Abi::Win64, no_probe), Ok(()));
        assert_eq!(check(&code, 0x1000, 4, Abi::Win64, no_probe), Ok(()));
        assert_eq!(
            check(&code, 0x1000, 5, Abi::Win64, no_probe),
            Err(Refusal::Fewer { found: 4, forwarded: 5 })
        );
        let five = entry_reading(&[0x48, 0x8B, 0x4D, 0x40]);
        assert_eq!(
            check(&five, 0x1000, 3, Abi::Win64, no_probe),
            Err(Refusal::More { found: 5, forwarded: 3 })
        );
    }

    const SYSV_PROLOGUE: [u8; 9] = [0x55, 0x48, 0x89, 0xE5, 0x53, 0x48, 0x83, 0xEC, 0x18];
    const SYSV_EPILOGUE: [u8; 7] = [0x48, 0x83, 0xC4, 0x18, 0x5B, 0x5D, 0xC3];

    fn sysv_entry_reading(body: &[u8]) -> Vec<u8> {
        [&SYSV_PROLOGUE[..], body, &SYSV_EPILOGUE[..]].concat()
    }

    #[test]
    fn a_sysv_entry_reads_six_register_arguments_then_the_frame_above_rbp() {
        let registers = sysv_entry_reading(&[0x48, 0x8B, 0x45, 0x08, 0x48, 0x8B, 0x45, 0xF0]);
        assert_eq!(read(&registers, 0x1000, Abi::SysV, no_probe), Ok(6));
        assert_eq!(check(&registers, 0x1000, 3, Abi::SysV, no_probe), Ok(()));
        assert_eq!(check(&registers, 0x1000, 6, Abi::SysV, no_probe), Ok(()));
        assert_eq!(
            check(&registers, 0x1000, 9, Abi::SysV, no_probe),
            Err(Refusal::Fewer { found: 6, forwarded: 9 })
        );
        let seventh = sysv_entry_reading(&[0x48, 0x8B, 0x45, 0x10]);
        assert_eq!(read(&seventh, 0x1000, Abi::SysV, no_probe), Ok(7));
        assert_eq!(
            check(&seventh, 0x1000, 6, Abi::SysV, no_probe),
            Err(Refusal::More { found: 7, forwarded: 6 })
        );
        let ninth = sysv_entry_reading(&[0x48, 0x8B, 0x45, 0x10, 0x48, 0x8B, 0x45, 0x20]);
        assert_eq!(check(&ninth, 0x1000, 9, Abi::SysV, no_probe), Ok(()));
    }

    #[test]
    fn a_sysv_call_with_pushed_arguments_keeps_its_own_frame() {
        let call = sysv_entry_reading(&[
            0x48, 0x89, 0xF8, 0x48, 0x83, 0xEC, 0x08, 0x6A, 0x18, 0xFF, 0x74, 0x24, 0x08, 0xE8, 0, 0x10, 0, 0, 0x48,
            0x83, 0xC4, 0x18, 0x48, 0x8B, 0x44, 0x24, 0x28,
        ]);
        assert_eq!(read(&call, 0x1000, Abi::SysV, no_probe), Ok(6));
        let seventh = sysv_entry_reading(&[
            0x48, 0x89, 0xF8, 0x48, 0x83, 0xEC, 0x08, 0xFF, 0x74, 0x24, 0x38, 0x48, 0x83, 0xC4, 0x08,
        ]);
        assert_eq!(read(&seventh, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    const PROBED: [u8; 25] = [
        0x55, 0x41, 0x57, 0xB8, 0x28, 0x10, 0x00, 0x00, 0xE8, 0xF3, 0x0F, 0x00, 0x00, 0x48, 0x29, 0xC4, 0x48, 0x8B,
        0x84, 0x24, 0x60, 0x10, 0x00, 0x00, 0xC3,
    ];

    const PAGED: [u8; 51] = [
        0x55, 0x48, 0x81, 0xEC, 0x00, 0x10, 0x00, 0x00, 0x48, 0xC7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, 0x48, 0x81,
        0xEC, 0x00, 0x10, 0x00, 0x00, 0x48, 0xC7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, 0x48, 0x81, 0xEC, 0x48, 0x08,
        0x00, 0x00, 0x85, 0xFF, 0x74, 0x00, 0x48, 0x8B, 0x84, 0x24, 0x58, 0x28, 0x00, 0x00, 0xC3,
    ];

    const PAGED_PUSH: [u8; 30] = [
        0x55, 0x48, 0x81, 0xEC, 0x00, 0x10, 0x00, 0x00, 0x48, 0xC7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, 0x50, 0x85,
        0xFF, 0x74, 0x00, 0x48, 0x8B, 0x84, 0x24, 0x18, 0x10, 0x00, 0x00, 0xC3,
    ];

    #[test]
    fn a_page_probe_ending_in_push_rax_counts_the_push() {
        assert_eq!(read(&PAGED_PUSH, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn a_frame_reserved_through_the_stack_probe_call_counts_its_size() {
        assert_eq!(read(&PROBED, 0x1000, Abi::Win64, |at| at == 0x2000), Ok(5));
    }

    #[test]
    fn a_frame_reserved_page_by_page_counts_every_page() {
        assert_eq!(read(&PAGED, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn refuses_a_frame_reserved_by_an_unknown_size() {
        assert_eq!(
            read(&[0x55, 0x48, 0x29, 0xC4, 0xC3], 0x1000, Abi::SysV, no_probe),
            Err(Refusal::UnknownStackChange(0x1001))
        );
        let uncalled = [0x55, 0xB8, 0x28, 0x10, 0x00, 0x00, 0x48, 0x29, 0xC4, 0xC3];
        assert_eq!(
            read(&uncalled, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::UnknownStackChange(0x1006))
        );
    }

    #[test]
    fn a_size_moved_into_eax_without_the_probe_ends_the_prologue() {
        let reserved_in_the_body = [
            0x48, 0x83, 0xEC, 0x28, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x83, 0xEC, 0x10, 0x85, 0xC9, 0x74, 0x06, 0x48,
            0x83, 0xC4, 0x10, 0xEB, 0x04, 0x48, 0x83, 0xC4, 0x10, 0x48, 0x8B, 0x44, 0x24, 0x50, 0x48, 0x83, 0xC4, 0x28,
            0xC3,
        ];
        assert_eq!(
            read(&reserved_in_the_body, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x100F))
        );
        let popped_in_the_body = [
            0x53, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x5B, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
        ];
        assert_eq!(read(&popped_in_the_body, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn refuses_a_frame_reserved_by_a_call_to_anything_but_the_probe() {
        let code = [
            0x55, 0xB8, 0x00, 0x10, 0x00, 0x00, 0xE8, 0x00, 0x00, 0x00, 0x00, 0x48, 0x29, 0xC4, 0x48, 0x8B, 0x44, 0x24,
            0x50, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, |at| at == 0x2000),
            Err(Refusal::NotStackProbe {
                at: 0x1006,
                target: 0x100B
            })
        );
        assert_eq!(read(&code, 0x1000, Abi::Win64, |at| at == 0x100B), Ok(4));
    }

    #[test]
    fn the_windows_image_has_one_stack_probe_and_calls_it() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let found = image.find_code(&super::CHKSTK).unwrap();
        assert_eq!(found.len(), 1);
        assert!(super::stack_probe(&image, Abi::Win64)(found[0]));
        assert!(!super::stack_probe(&image, Abi::SysV)(found[0]));
        assert!(!image.call_refs(found[0]).is_empty());
    }

    #[test]
    fn a_page_store_without_another_page_ends_the_prologue() {
        let code = [
            0x48, 0x81, 0xEC, 0x00, 0x10, 0x00, 0x00, 0x48, 0xC7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00, 0x53, 0x85, 0xFF,
            0x74, 0x00, 0x5B, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x1012))
        );
    }

    #[test]
    fn a_frame_pointer_set_after_the_prologue_is_followed() {
        let moved = [
            0x55, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xE5, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(read(&moved, 0x1000, Abi::SysV, no_probe), Ok(7));
        let cleared = [0x55, 0x31, 0xC0, 0x48, 0x89, 0xE5, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3];
        assert_eq!(read(&cleared, 0x1000, Abi::SysV, no_probe), Ok(7));
        let pointed = [
            0x55, 0x48, 0x83, 0xEC, 0x20, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8D, 0x6C, 0x24, 0x20, 0x48, 0x8B, 0x45,
            0x30, 0x48, 0x83, 0xC4, 0x20, 0x5D, 0xC3,
        ];
        assert_eq!(read(&pointed, 0x1000, Abi::Win64, no_probe), Ok(5));
        let reserved_late = [
            0x55, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8D, 0x6C, 0x24, 0x20, 0x48, 0x8B, 0x45,
            0x30, 0xC3,
        ];
        assert_eq!(read(&reserved_late, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn a_frame_pointer_set_in_the_body_reaches_a_branch_target() {
        let branched = [
            0x55, 0x31, 0xC0, 0x48, 0x89, 0xE5, 0x85, 0xFF, 0x74, 0x02, 0x5D, 0xC3, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(read(&branched, 0x1000, Abi::SysV, no_probe), Ok(7));
        let looped = [
            0x55, 0x48, 0x83, 0xEC, 0x20, 0xB8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8D, 0x6C, 0x24, 0x20, 0x48, 0x8B, 0x45,
            0x30, 0xFF, 0xC9, 0x75, 0xF8, 0x48, 0x83, 0xC4, 0x20, 0x5D, 0xC3,
        ];
        assert_eq!(read(&looped, 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn refuses_a_read_through_rbp_where_paths_disagree_on_it() {
        let forward = [
            0x55, 0x31, 0xC0, 0x85, 0xFF, 0x74, 0x03, 0x48, 0x89, 0xE5, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&forward, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::MixedFramePointer(0x100A))
        );
        let backward = [
            0x55, 0x31, 0xC0, 0x48, 0x8B, 0x45, 0x10, 0x48, 0x89, 0xE5, 0x85, 0xFF, 0x75, 0xF5, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&backward, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::MixedFramePointer(0x1003))
        );
        let unread = [0x55, 0x31, 0xC0, 0x85, 0xFF, 0x74, 0x03, 0x48, 0x89, 0xE5, 0x5D, 0xC3];
        assert_eq!(read(&unread, 0x1000, Abi::SysV, no_probe), Ok(6));
    }

    #[test]
    fn a_block_entered_only_by_a_branch_back_takes_its_frame_pointer() {
        let padded = [
            0x55, 0x31, 0xC0, 0x48, 0x89, 0xE5, 0xEB, 0x07, 0x0F, 0x1F, 0x00, 0x48, 0x8B, 0x45, 0x10, 0xFF, 0xC9, 0x75,
            0xF8, 0x5D, 0xC3,
        ];
        assert_eq!(read(&padded, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn code_after_an_indirect_jump_takes_the_frame_pointer_at_the_jump() {
        let code = [
            0x55, 0x31, 0xC0, 0x48, 0x89, 0xE5, 0xFF, 0xE0, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn refuses_a_read_through_rbp_where_an_indirect_jump_may_land_with_another_rbp() {
        let popped = [
            0x55, 0x31, 0xC0, 0x48, 0x89, 0xE5, 0xFF, 0xE0, 0x5D, 0x48, 0x8B, 0x45, 0x10, 0xC3,
        ];
        assert_eq!(
            read(&popped, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::IndirectJumpFramePointer(0x1009))
        );
        let earlier = [
            0x55, 0x31, 0xC0, 0x48, 0x8B, 0x45, 0x10, 0x48, 0x89, 0xE5, 0xFF, 0xE0, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&earlier, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::IndirectJumpFramePointer(0x1003))
        );
    }

    #[test]
    fn rbp_loaded_from_another_register_is_no_frame_pointer() {
        let code = [
            0x55, 0x48, 0x89, 0xE5, 0x48, 0x89, 0xFD, 0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(6));
    }

    #[test]
    fn a_known_register_added_to_the_frame_pointer_moves_it() {
        let code = [
            &[0x55, 0x48, 0x89, 0xE5][..],
            &[0xBE, 0x08, 0x00, 0x00, 0x00],
            &[0x48, 0x01, 0xF5],
            &[0x48, 0x8B, 0x45, 0x08, 0x5D, 0xC3],
        ]
        .concat();
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
        let unknown = [&code[..4], &code[9..]].concat();
        assert_eq!(
            read(&unknown, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::UnfollowedFramePointerWrite(0x1004))
        );
    }

    #[test]
    fn refuses_a_conditional_or_self_relative_write_to_the_frame_pointer() {
        let conditional = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x85, 0xFF, 0x48, 0x0F, 0x44, 0xEE, 0x75, 0x02, 0x5D, 0xC3, 0x48, 0x8B,
            0x45, 0x10, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&conditional, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::UnfollowedFramePointerWrite(0x1008))
        );
        for write in [&[0x48, 0x8D, 0x6D, 0x08][..], &[0x48, 0x83, 0xC5, 0x08]] {
            let code = [
                &[0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0][..],
                write,
                &[0x48, 0x8B, 0x45, 0x10, 0x5D, 0xC3],
            ]
            .concat();
            assert_eq!(
                read(&code, 0x1000, Abi::SysV, no_probe),
                Err(Refusal::UnfollowedFramePointerWrite(0x1006)),
                "{write:02X?}"
            );
        }
        let unframed = [
            0x48, 0x89, 0xF8, 0x85, 0xFF, 0x48, 0x0F, 0x44, 0xEE, 0x48, 0x8D, 0x6D, 0x08, 0xC3,
        ];
        assert_eq!(read(&unframed, 0x1000, Abi::SysV, no_probe), Ok(6));
    }

    #[test]
    fn a_pop_right_after_the_prologue_lowers_the_frame() {
        let popped = [0x53, 0x5B, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3];
        assert_eq!(read(&popped, 0x1000, Abi::SysV, no_probe), Ok(7));
        let probed = [
            0x50, 0xB8, 0x00, 0x10, 0x00, 0x00, 0xE8, 0xF5, 0x0F, 0x00, 0x00, 0x48, 0x29, 0xC4, 0x58, 0x48, 0x8B, 0x84,
            0x24, 0x28, 0x10, 0x00, 0x00, 0xC3,
        ];
        assert_eq!(read(&probed, 0x1000, Abi::Win64, |at| at == 0x2000), Ok(5));
    }

    #[test]
    fn refuses_a_jump_while_the_frame_differs_from_the_body() {
        let code = [
            0x55, 0x48, 0x83, 0xEC, 0x20, 0x85, 0xC9, 0x74, 0x06, 0x48, 0x83, 0xC4, 0x20, 0xEB, 0x04, 0x48, 0x83, 0xC4,
            0x20, 0x48, 0x8B, 0x44, 0x24, 0x30, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x100D))
        );
    }

    #[test]
    fn refuses_a_jump_out_of_the_function() {
        let tail = [0x48, 0x89, 0xF8, 0xE9, 0x00, 0x10, 0x00, 0x00, 0xC3];
        assert_eq!(
            read(&tail, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::TailJump {
                at: 0x1003,
                target: 0x2008
            })
        );
        let framed = [0x55, 0x48, 0x89, 0xE5, 0x5D, 0xE9, 0x00, 0x10, 0x00, 0x00];
        assert_eq!(
            read(&framed, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::TailJump {
                at: 0x1005,
                target: 0x200A
            })
        );
        let conditional = [0x85, 0xFF, 0x0F, 0x84, 0x00, 0x10, 0x00, 0x00, 0xC3];
        assert_eq!(
            read(&conditional, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::TailJump {
                at: 0x1002,
                target: 0x2008
            })
        );
    }

    #[test]
    fn a_tail_jump_after_the_frame_is_restored_reads_what_its_target_reads() {
        let restored = [
            &PROLOGUE[..],
            &[0x48, 0x8B, 0x4D, 0x40],
            &EPILOGUE[..6],
            &[0xE9, 0x00, 0x10, 0x00, 0x00],
        ]
        .concat();
        for (target_reads, expected) in [(Some(4), Ok(5)), (Some(7), Ok(7))] {
            assert_eq!(
                read_x86(&restored, 0x1000, &[], Abi::Win64, &no_probe, &|_| None, &|target| {
                    (target == 0x201A).then_some(target_reads).flatten()
                }),
                expected
            );
        }
        let conditional = [0x85, 0xFF, 0x0F, 0x84, 0x00, 0x10, 0x00, 0x00, 0xC3];
        assert_eq!(
            read_x86(&conditional, 0x1000, &[], Abi::SysV, &no_probe, &|_| None, &|_| Some(6)),
            Ok(6)
        );
        assert_eq!(
            read_x86(&conditional, 0x1000, &[], Abi::SysV, &no_probe, &|_| None, &|_| Some(7)),
            Ok(7)
        );
    }

    #[test]
    fn refuses_a_tail_jump_its_target_cannot_be_followed_for_or_while_the_frame_is_up() {
        let restored = [&PROLOGUE[..], &EPILOGUE[..6], &[0xE9, 0x00, 0x10, 0x00, 0x00]].concat();
        assert_eq!(
            read_x86(&restored, 0x1000, &[], Abi::Win64, &no_probe, &|_| None, &|_| None),
            Err(Refusal::TailJump {
                at: 0x1011,
                target: 0x2016
            })
        );
        let framed = [&PROLOGUE[..], &[0xE9, 0x00, 0x10, 0x00, 0x00]].concat();
        assert_eq!(
            read_x86(&framed, 0x1000, &[], Abi::Win64, &no_probe, &|_| None, &|_| Some(4)),
            Err(Refusal::TailJump {
                at: 0x100B,
                target: 0x2010
            })
        );
        let saved = [&PROLOGUE[..], &EPILOGUE[..5], &[0xE9, 0x00, 0x10, 0x00, 0x00]].concat();
        assert_eq!(
            read_x86(&saved, 0x1000, &[], Abi::Win64, &no_probe, &|_| None, &|_| Some(4)),
            Err(Refusal::TailJump {
                at: 0x1010,
                target: 0x2015
            })
        );
        let from_rbp = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x48, 0x89, 0xEC, 0x5D, 0xE9, 0x00, 0x10, 0x00, 0x00,
        ];
        assert_eq!(
            read_x86(&from_rbp, 0x1000, &[], Abi::SysV, &no_probe, &|_| None, &|_| Some(6)),
            Err(Refusal::TailJump {
                at: 0x100A,
                target: 0x200F
            })
        );
    }

    #[test]
    fn a_counter_branch_is_a_conditional_jump() {
        for branch in [0xE3, 0xE2, 0xE1, 0xE0] {
            let code = [
                0x53, 0x48, 0x89, 0xF8, 0x5B, branch, 0x02, 0x53, 0xC3, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
            ];
            assert_eq!(
                read(&code, 0x1000, Abi::SysV, no_probe),
                Err(Refusal::FrameDiffersAtBranch(0x1005)),
                "{branch:#x}"
            );
        }
    }

    #[test]
    fn refuses_a_call_into_the_function_body() {
        let code = [
            0x41, 0x54, 0xE8, 0x04, 0x00, 0x00, 0x00, 0x48, 0x83, 0xEC, 0x10, 0x48, 0x8B, 0x44, 0x24, 0x68, 0x5B, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::CallInsideFunction {
                at: 0x1002,
                target: 0x100B
            })
        );
        let recursive = [
            0x48, 0x89, 0xF8, 0xE8, 0xF8, 0xFF, 0xFF, 0xFF, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
        ];
        assert_eq!(read(&recursive, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn a_push_of_anything_but_a_register_starts_the_body() {
        let popped = [0x53, 0x6A, 0x10, 0x5F, 0x48, 0x8B, 0x44, 0x24, 0x10, 0x5B, 0xC3];
        assert_eq!(read(&popped, 0x1000, Abi::SysV, no_probe), Ok(7));
        assert_eq!(
            read(&[0xFF, 0x74, 0x24, 0x08, 0x58, 0xC3], 0x1000, Abi::SysV, no_probe),
            Ok(7)
        );
    }

    const HOME_SAVE_PROLOGUE: [u8; 13] = [
        0x48, 0x89, 0x5C, 0x24, 0x10, 0x57, 0x48, 0x81, 0xEC, 0xA0, 0x00, 0x00, 0x00,
    ];
    const HOME_SAVE_BODY: [u8; 24] = [
        0x48, 0x85, 0xC9, 0x75, 0x02, 0x31, 0xC0, 0x48, 0x8B, 0x9C, 0x24, 0xB8, 0x00, 0x00, 0x00, 0x48, 0x81, 0xC4,
        0xA0, 0x00, 0x00, 0x00, 0x5F, 0xC3,
    ];

    fn home_save(slot: u8) -> Vec<u8> {
        let mut code = [&HOME_SAVE_PROLOGUE[..], &HOME_SAVE_BODY[..]].concat();
        code[4] = slot;
        code
    }

    #[test]
    fn a_win64_prologue_stays_open_across_a_save_into_the_home_space() {
        assert_eq!(read(&home_save(0x10), 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(check(&home_save(0x10), 0x1000, 3, Abi::Win64, no_probe), Ok(()));
        assert_eq!(read(&home_save(0x08), 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(read(&home_save(0x20), 0x1000, Abi::Win64, no_probe), Ok(4));
        let pushed_first = [
            &[
                0x57, 0x48, 0x89, 0x5C, 0x24, 0x18, 0x48, 0x81, 0xEC, 0xA0, 0x00, 0x00, 0x00,
            ][..],
            &HOME_SAVE_BODY[..],
        ]
        .concat();
        assert_eq!(read(&pushed_first, 0x1000, Abi::Win64, no_probe), Ok(4));
    }

    #[test]
    fn a_store_outside_the_home_space_ends_the_prologue() {
        let branch = 0x1000 + HOME_SAVE_PROLOGUE.len() + 3;
        for slot in [0x00, 0x24, 0x28] {
            assert_eq!(
                read(&home_save(slot), 0x1000, Abi::Win64, no_probe),
                Err(Refusal::FrameDiffersAtBranch(branch)),
                "{slot:#x}"
            );
        }
        assert_eq!(
            read(&home_save(0x10), 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(branch))
        );
        let branched_to = [&HOME_SAVE_PROLOGUE[..], &[0xEB, 0xF1][..]].concat();
        assert_eq!(
            read(&branched_to, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x1000 + HOME_SAVE_PROLOGUE.len()))
        );
    }

    #[test]
    fn refuses_a_pop_below_the_entry_stack() {
        assert_eq!(
            read(&[0x48, 0x89, 0xF8, 0x5B, 0xC3], 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameUnderflow(0x1003))
        );
    }

    #[test]
    fn refuses_a_stack_read_after_the_stack_pointer_comes_back_from_rbp() {
        let code = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x48, 0x89, 0xEC, 0x48, 0x8B, 0x04, 0x24, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::StackReadAfterRestore(0x1009))
        );
    }

    #[test]
    fn refuses_a_stack_read_through_an_index_register() {
        assert_eq!(
            read(
                &[0x48, 0x89, 0xF8, 0x48, 0x8B, 0x04, 0x0C, 0xC3],
                0x1000,
                Abi::SysV,
                no_probe
            ),
            Err(Refusal::IndexedStackRead(0x1003))
        );
    }

    #[test]
    fn a_stack_read_through_an_index_from_inside_the_frame_reads_a_local() {
        let local = [
            0x48, 0x83, 0xEC, 0x20, 0x8A, 0x44, 0x0C, 0x08, 0x48, 0x83, 0xC4, 0x20, 0xC3,
        ];
        assert_eq!(read(&local, 0x1000, Abi::SysV, no_probe), Ok(6));
        let above = [
            0x48, 0x83, 0xEC, 0x20, 0x8A, 0x44, 0x0C, 0x28, 0x48, 0x83, 0xC4, 0x20, 0xC3,
        ];
        assert_eq!(
            read(&above, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::IndexedStackRead(0x1004))
        );
    }

    #[test]
    fn an_indexed_byte_read_must_start_inside_the_rbp_frame() {
        let mut code = [
            0x55, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xe5, 0x8a, 0x44, 0x0d, 0x10, 0x48, 0x83, 0xc4, 0x20, 0x5d, 0xc3,
        ];
        assert_eq!(read(&code, 0x1000, Abi::Win64, no_probe), Ok(4));
        code[11] = 0x30;
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::IndexedStackRead(0x1008))
        );
    }

    #[test]
    fn a_home_space_spill_or_endbr64_before_the_pushes_stays_in_the_prologue() {
        let spilled = |body: &[u8]| {
            [
                &[
                    0x48, 0x89, 0x5C, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x85, 0xC9, 0x74, 0x01, 0x90,
                ][..],
                body,
                &[0x48, 0x83, 0xC4, 0x20, 0x5F, 0xC3],
            ]
            .concat()
        };
        assert_eq!(read(&spilled(&[]), 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(
            read(&spilled(&[0x48, 0x8B, 0x44, 0x24, 0x50]), 0x1000, Abi::Win64, no_probe),
            Ok(5)
        );
        let branded = [0xF3, 0x0F, 0x1E, 0xFA, 0x53, 0x85, 0xFF, 0x74, 0x01, 0x90, 0x5B, 0xC3];
        assert_eq!(read(&branded, 0x1000, Abi::SysV, no_probe), Ok(6));
    }

    #[test]
    fn a_stack_read_through_an_index_holding_a_constant_on_every_path_reads_each_slot() {
        let both = |first: u8| {
            entry_reading(&[
                0x85, 0xC9, 0x74, 0x05, 0x6A, 0x28, 0x58, 0xEB, 0x05, 0xB8, first, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4C,
                0x05, 0x10,
            ])
        };
        assert_eq!(read(&both(0x20), 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(read(&both(0x30), 0x1000, Abi::Win64, no_probe), Ok(5));
    }

    #[test]
    fn refuses_a_stack_read_through_an_index_without_a_constant_on_every_path() {
        let one_path = entry_reading(&[
            0x85, 0xC9, 0x74, 0x05, 0x48, 0x89, 0xD0, 0xEB, 0x05, 0xB8, 0x20, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4C, 0x05,
            0x10,
        ]);
        assert_eq!(
            read(&one_path, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::IndexedStackRead(0x1019))
        );
        let called = entry_reading(&[
            0xB8, 0x20, 0x00, 0x00, 0x00, 0xE8, 0x00, 0x10, 0x00, 0x00, 0x48, 0x8B, 0x4C, 0x05, 0x10,
        ]);
        assert_eq!(
            read(&called, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::IndexedStackRead(0x1015))
        );
        let looped = entry_reading(&[
            0xB8, 0x20, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4C, 0x05, 0x10, 0xFF, 0xC0, 0x85, 0xC9, 0x75, 0xF5,
        ]);
        assert_eq!(
            read(&looped, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::IndexedStackRead(0x1010))
        );
        let indirect = entry_reading(&[
            0x85, 0xC9, 0x74, 0x02, 0xFF, 0xE2, 0xB8, 0x20, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4C, 0x05, 0x10,
        ]);
        assert_eq!(
            read(&indirect, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::IndexedStackRead(0x1016))
        );
    }

    #[test]
    fn a_loop_counter_bounded_by_a_compare_reads_each_slot_it_reaches() {
        let counted = |bound: u8| {
            entry_reading(&[
                0x31, 0xF6, 0x48, 0x83, 0xFE, bound, 0x74, 0x0F, 0x48, 0x8B, 0x4C, 0xF5, 0x30, 0xE8, 0x00, 0x10, 0x00,
                0x00, 0x48, 0xFF, 0xC6, 0xEB, 0xEB,
            ])
        };
        assert_eq!(read(&counted(2), 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(read(&counted(3), 0x1000, Abi::Win64, no_probe), Ok(5));
        assert_eq!(
            read(&counted(2), 0x1000, Abi::SysV, no_probe),
            Err(Refusal::IndexedStackRead(0x1013))
        );
        let kept = entry_reading(&[
            0xB8, 0x20, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x4C, 0x05, 0x10, 0x85, 0xC9, 0x75, 0xF7,
        ]);
        assert_eq!(read(&kept, 0x1000, Abi::Win64, no_probe), Ok(4));
    }

    #[test]
    fn a_tail_jump_through_a_slot_reads_what_its_target_reads() {
        let code = [0xFF, 0x25, 0x00, 0x01, 0x00, 0x00];
        let slot = |at| match at {
            0x1106 => Some(0x5000),
            0x110A => Some(0),
            _ => None,
        };
        for (target_reads, expected) in [(Some(7), Ok(7)), (None, Ok(6))] {
            assert_eq!(
                read_x86(&code, 0x1000, &[], Abi::SysV, &no_probe, &slot, &|target| {
                    (target == 0x5000).then_some(target_reads).flatten()
                }),
                expected
            );
        }
    }

    #[test]
    fn a_jump_table_leaves_unknown_only_the_constants_where_it_lands() {
        let code = entry_reading(&[
            0xBE, 0x30, 0x00, 0x00, 0x00, 0x85, 0xC9, 0x74, 0x10, 0x48, 0x8D, 0x0D, 0x00, 0x00, 0x00, 0x00, 0x48, 0x63,
            0x04, 0x91, 0x48, 0x01, 0xC8, 0xFF, 0xE0, 0x48, 0x8B, 0x4C, 0x35, 0x10,
        ]);
        for (landing, expected) in [(30, Ok(5)), (25, Err(Refusal::IndexedStackRead(0x1024)))] {
            assert_eq!(
                read_x86(
                    &code,
                    0x1000,
                    &[],
                    Abi::Win64,
                    &no_probe,
                    &|at| (at == 0x101B).then_some(landing - 16),
                    &|_| None
                ),
                expected
            );
        }
    }

    #[test]
    fn a_jump_table_gives_its_frame_pointer_only_to_its_landings() {
        for (gap, expected) in [(0xB2, Ok(6)), (0xB0, Err(Refusal::IndirectJumpFramePointer(0x1029)))] {
            let code = [
                0x55, 0x48, 0x83, 0xEC, 0x20, 0x85, 0xFF, 0x74, 0x1D, 0x48, 0x8D, 0x6C, 0x24, 0x10, 0x48, 0x8D, 0x0D,
                0x00, 0x00, 0x00, 0x00, 0x48, 0x63, 0x04, 0x81, 0x48, 0x01, 0xC8, gap, 0x01, 0xFF, 0xE0, 0x48, 0x83,
                0xC4, 0x20, 0x5D, 0xC3, 0x48, 0x89, 0xFD, 0x48, 0x8B, 0x45, 0x00, 0x48, 0x83, 0xC4, 0x20, 0x5D, 0xC3,
            ];
            assert_eq!(
                read_x86(
                    &code,
                    0x1000,
                    &[],
                    Abi::SysV,
                    &no_probe,
                    &|at| (at == 0x1015).then_some(0x0B),
                    &|_| None
                ),
                expected
            );
        }
    }

    #[test]
    fn refuses_bytes_that_do_not_decode() {
        assert_eq!(
            read(&[0x48, 0x89, 0xF8, 0x06, 0xC3], 0x1000, Abi::SysV, no_probe),
            Err(Refusal::Undecodable(0x1003))
        );
    }

    #[test]
    fn a_constant_popped_into_rbp_ends_the_frame_pointer_past_a_branch_target() {
        let code = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x6A, 0x00, 0x5D, 0x85, 0xFF, 0x74, 0x00, 0x48, 0x8B, 0x45, 0x40, 0xC3,
        ];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(6));
    }

    #[test]
    fn a_constant_pushed_below_the_entry_stack_underflows() {
        let code = [0x48, 0x89, 0xF8, 0x48, 0x83, 0xEC, 0xF8, 0x6A, 0x0B, 0x5B, 0xC3];
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::FrameUnderflow(0x1007))
        );
    }

    #[test]
    fn a_pop_into_memory_lowers_the_frame() {
        let code = [
            0x48, 0x89, 0xF8, 0x50, 0x8F, 0x44, 0x24, 0xF0, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
        ];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn a_pop_into_memory_addresses_the_stack_after_it_moves() {
        let code = [0x48, 0x89, 0xF8, 0x50, 0x8F, 0x44, 0x24, 0x08, 0xC3];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn a_pop_into_the_flags_lowers_the_frame() {
        let code = [0x48, 0x89, 0xF8, 0x50, 0x9D, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3];
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn refuses_a_stack_step_of_other_than_eight_bytes() {
        for step in [
            &[0x66, 0x8F, 0x44, 0x24, 0x08][..],
            &[0x66, 0x58],
            &[0x66, 0x9D],
            &[0x66, 0x9C],
            &[0x66, 0x50],
            &[0x66, 0x6A, 0x01],
            &[0x66, 0xFF, 0x74, 0x24, 0x08],
        ] {
            let code = [
                &[0x48, 0x89, 0xF8, 0x50][..],
                step,
                &[0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3],
            ]
            .concat();
            assert_eq!(
                read(&code, 0x1000, Abi::SysV, no_probe),
                Err(Refusal::UnknownStackChange(0x1004)),
                "{step:02X?}"
            );
        }
    }

    #[test]
    fn refuses_rbp_set_from_the_stack_pointer_after_it_comes_back_from_rbp() {
        let code = [
            0x55, 0x56, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x6C, 0x24, 0x20, 0x48, 0x89, 0xEC, 0x48, 0x89, 0xE5, 0x48,
            0x8B, 0x45, 0x30, 0x5E, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FramePointerAfterRestore(0x100E))
        );
    }

    #[test]
    fn leave_restores_the_stack_pointer_from_rbp() {
        let code = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x48, 0x83, 0xEC, 0x10, 0xC9, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::StackReadAfterRestore(0x100B))
        );
    }

    #[test]
    fn refuses_a_branch_after_leave() {
        let jumped = [
            0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0xC9, 0xEB, 0x00, 0x48, 0x8B, 0x44, 0x24, 0x08, 0xC3,
        ];
        assert_eq!(
            read(&jumped, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::BranchAfterRestore(0x1007))
        );
        let fallen = [0x55, 0x48, 0x89, 0xE5, 0x31, 0xC0, 0x85, 0xFF, 0x74, 0x01, 0xC9, 0xC3];
        assert_eq!(
            read(&fallen, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::BranchAfterRestore(0x100B))
        );
    }

    #[test]
    fn refuses_a_branch_back_to_the_instruction_that_ends_the_prologue() {
        let code = [
            0x55, 0x31, 0xC0, 0x85, 0xFF, 0x74, 0xFA, 0x48, 0x89, 0xE5, 0x75, 0xF5, 0x5D, 0xC3,
        ];
        for abi in [Abi::SysV, Abi::Win64] {
            assert_eq!(
                read(&code, 0x1000, abi, no_probe),
                Err(Refusal::BranchOutsideBody {
                    at: 0x1005,
                    target: 0x1001
                }),
                "{abi:?}"
            );
        }
    }

    #[test]
    fn refuses_a_branch_back_to_the_load_that_ends_a_reserved_prologue() {
        let code = [
            0x55, 0x53, 0x48, 0x83, 0xEC, 0x18, 0x48, 0x8B, 0x07, 0x48, 0x85, 0xC0, 0x74, 0x0C, 0x48, 0x8D, 0x6C, 0x24,
            0x08, 0x75, 0xF1, 0x48, 0x89, 0xC5, 0xEB, 0xEC, 0x48, 0x83, 0xC4, 0x18, 0x5B, 0x5D, 0xC3,
        ];
        for abi in [Abi::SysV, Abi::Win64] {
            assert_eq!(
                read(&code, 0x1000, abi, no_probe),
                Err(Refusal::BranchOutsideBody {
                    at: 0x1013,
                    target: 0x1006
                }),
                "{abi:?}"
            );
        }
    }

    #[test]
    fn refuses_a_sysv_branch_back_to_a_stack_read_before_rbp_is_set() {
        let code = [
            0x55, 0x48, 0x8B, 0x45, 0x10, 0x48, 0x89, 0xE5, 0x85, 0xFF, 0x75, 0xF5, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::BranchOutsideBody {
                at: 0x100A,
                target: 0x1001
            })
        );
    }

    #[test]
    fn refuses_a_win64_branch_back_to_a_stack_read_before_rbp_is_set() {
        let code = [
            0x55, 0x48, 0x8B, 0x45, 0x30, 0x48, 0x89, 0xE5, 0x85, 0xC9, 0x75, 0xF5, 0x5D, 0xC3,
        ];
        assert_eq!(
            read(&code, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::BranchOutsideBody {
                at: 0x100A,
                target: 0x1001
            })
        );
    }

    #[test]
    fn refuses_a_branch_into_the_prologue_or_inside_an_instruction() {
        for (code, at, target) in [
            (
                &[0x55, 0x53, 0x31, 0xC0, 0x85, 0xFF, 0x75, 0xF9, 0x5B, 0x5D, 0xC3][..],
                0x1006,
                0x1001,
            ),
            (&[0x31, 0xC0, 0x85, 0xFF, 0x75, 0xFD, 0xC3], 0x1004, 0x1003),
            (
                &[0x31, 0xC0, 0x85, 0xFF, 0x74, 0x01, 0x48, 0x8B, 0x45, 0x10, 0xC3],
                0x1004,
                0x1007,
            ),
        ] {
            assert_eq!(
                read(code, 0x1000, Abi::SysV, no_probe),
                Err(Refusal::BranchOutsideBody { at, target }),
                "{code:02X?}"
            );
        }
    }

    #[test]
    fn a_read_in_the_windows_shadow_space_is_a_stack_argument_in_sysv() {
        let spill = entry_reading(&[0x48, 0x89, 0x4D, 0x28]);
        assert_eq!(read(&spill, 0x1000, Abi::Win64, no_probe), Ok(4));
        assert_eq!(read(&spill, 0x1000, Abi::SysV, no_probe), Ok(8));
    }

    fn shrink_wrapped(guard: [u8; 2], branch: [u8; 2], exit: &[u8]) -> Vec<u8> {
        [
            &[0x85, 0xFF][..],
            &guard,
            &[0x53, 0x55, 0x48, 0x89, 0xFB, 0x85, 0xF6],
            &branch,
            &[0x48, 0x8B, 0x44, 0x24, 0x18, 0x5D, 0x5B, 0xC3, 0x0F, 0x1F, 0x00],
            exit,
        ]
        .concat()
    }

    const LOOPED_EXIT: [u8; 15] = [
        0x31, 0xC0, 0xEB, 0x06, 0x0F, 0x1F, 0x40, 0x00, 0xFF, 0xC0, 0x39, 0xF8, 0x72, 0xFA, 0xC3,
    ];

    #[test]
    fn a_shrink_wrapped_entry_branches_to_its_exit_before_the_pushes() {
        let code = shrink_wrapped([0x74, 0x14], [0x74, 0x05], &LOOPED_EXIT);
        assert_eq!(read(&code, 0x1000, Abi::SysV, no_probe), Ok(7));
    }

    #[test]
    fn refuses_a_shrink_wrapped_exit_that_jumps_indirectly_or_meets_the_body() {
        let indirect = shrink_wrapped([0x74, 0x14], [0x74, 0x05], &[0xFF, 0xE0]);
        assert_eq!(
            read(&indirect, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x1018))
        );
        let met = shrink_wrapped([0x74, 0x14], [0x74, 0x0B], &LOOPED_EXIT);
        assert_eq!(
            read(&met, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x100B))
        );
        let unguarded = shrink_wrapped([0x90, 0x90], [0x74, 0x05], &LOOPED_EXIT);
        assert_eq!(
            read(&unguarded, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x100B))
        );
    }

    const DYN_WRAPPER: [u8; 22] = [
        0x53, 0x89, 0xF3, 0xE8, 0x00, 0x10, 0x00, 0x00, 0x48, 0x89, 0xC7, 0x89, 0xDE, 0x31, 0xD2, 0x48, 0x8B, 0x48,
        0x10, 0x5B, 0xFF, 0xE1,
    ];

    #[test]
    fn an_indirect_tail_jump_through_an_argument_register_reads_no_stack_argument() {
        assert_eq!(read(&DYN_WRAPPER, 0x1000, Abi::SysV, no_probe), Ok(6));
        assert_eq!(check(&DYN_WRAPPER, 0x1000, 2, Abi::SysV, no_probe), Ok(()));
    }

    #[test]
    fn refuses_an_indirect_tail_jump_that_may_pass_an_argument_through() {
        let passed = [
            0x53, 0x48, 0x8B, 0x47, 0x08, 0x48, 0x8B, 0x48, 0x10, 0x48, 0x89, 0xC7, 0x5B, 0xFF, 0xE1,
        ];
        assert_eq!(
            read(&passed, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x100D))
        );
        assert_eq!(
            read(&DYN_WRAPPER, 0x1000, Abi::Win64, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x1014))
        );
        let through_rax = [&DYN_WRAPPER[..21], &[0xE0]].concat();
        assert_eq!(
            read(&through_rax, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::FrameDiffersAtBranch(0x1014))
        );
    }

    const SPLIT: [u8; 11] = [0x53, 0x85, 0xFF, 0x0F, 0x85, 0xF7, 0x0F, 0x00, 0x00, 0x5B, 0xC3];

    fn read_with_cold(code: &[u8], cold: &[u8]) -> Result<usize, Refusal> {
        read_x86(
            code,
            0x1000,
            &[(0x2000, cold)],
            Abi::SysV,
            &no_probe,
            &|_| None,
            &|_| None,
        )
    }

    #[test]
    fn a_jump_into_a_cold_block_reads_it_at_the_same_depth() {
        let cold = [0x48, 0x8B, 0x44, 0x24, 0x10, 0xE9, 0xFF, 0xEF, 0xFF, 0xFF];
        assert_eq!(read_with_cold(&SPLIT, &cold), Ok(7));
        assert_eq!(
            read(&SPLIT, 0x1000, Abi::SysV, no_probe),
            Err(Refusal::TailJump {
                at: 0x1003,
                target: 0x2000
            })
        );
    }

    #[test]
    fn refuses_a_cold_block_that_jumps_back_at_another_depth_or_is_entered_unframed() {
        let pushed = [0x50, 0xE9, 0x03, 0xF0, 0xFF, 0xFF];
        assert_eq!(
            read_with_cold(&SPLIT, &pushed),
            Err(Refusal::FrameDiffersAtBranch(0x2001))
        );
        let unframed = [0xE9, 0xFB, 0x0F, 0x00, 0x00];
        assert_eq!(
            read_with_cold(&unframed, &[0xC3]),
            Err(Refusal::TailJump {
                at: 0x1000,
                target: 0x2000
            })
        );
    }

    fn arm64_bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn arm64_reads_eight_registers_then_stack_arguments() {
        // stp x29, x30, [sp, #-0x20]!; mov x29, sp; sub sp, sp, #0x10; ldr x0, [x29, #0x20]; add sp, sp, #0x10; ldp x29, x30, [sp], #0x20; ret
        let ninth = arm64_bytes(&[
            0xA9BE_7BFD,
            0x9100_03FD,
            0xD100_43FF,
            0xF940_13A0,
            0x9100_43FF,
            0xA8C2_7BFD,
            0xD65F_03C0,
        ]);
        assert_eq!(read(&ninth, 0x1000, Abi::Arm64, no_probe), Ok(9));
        assert_eq!(check(&ninth, 0x1000, 9, Abi::Arm64, no_probe), Ok(()));
        assert_eq!(
            check(&ninth, 0x1000, 8, Abi::Arm64, no_probe),
            Err(Refusal::More { found: 9, forwarded: 8 })
        );

        // Register-only function reading saved x30 at [x29, #0x8] (below caller frame): 8 register args.
        let reg_only = arm64_bytes(&[0xA9BE_7BFD, 0x9100_03FD, 0xF940_07A0, 0xA8C2_7BFD, 0xD65F_03C0]);
        assert_eq!(read(&reg_only, 0x1000, Abi::Arm64, no_probe), Ok(8));
        assert_eq!(check(&reg_only, 0x1000, 6, Abi::Arm64, no_probe), Ok(()));
    }

    #[test]
    fn arm64_counts_stack_arguments_past_inline_stack_probes() {
        // ASM: stp x29, x30, [sp, #-0x10]!; mov x29, sp; sub sp, sp, #0x1, lsl #12; ldr xzr, [sp]; sub sp, sp, #0x20;
        // ldr xzr, [sp]; cmp x0, #0x4; b.lo +8; ldr x9, [x29, #0x10]; mov sp, x29; ldp x29, x30, [sp], #0x10; ret
        let probed = arm64_bytes(&[
            0xA9BF_7BFD,
            0x9100_03FD,
            0xD140_07FF,
            0xF940_03FF,
            0xD100_83FF,
            0xF940_03FF,
            0xF100_101F,
            0x5400_0043,
            0xF940_0BA9,
            0x9100_03BF,
            0xA8C1_7BFD,
            0xD65F_03C0,
        ]);
        assert_eq!(read(&probed, 0x1000, Abi::Arm64, no_probe), Ok(9));
    }

    #[test]
    fn a_post_indexed_stack_probe_reserves_the_last_part_of_the_frame() {
        let probed = arm64_bytes(&[0xD140_07FF, 0xF859_07FF, 0xF948_3BE9, 0xD65F_03C0]);
        assert_eq!(read(&probed, 0x1000, Abi::Arm64, no_probe), Ok(9));
    }

    #[test]
    fn arm64_handles_darwin_chkstk_and_refusals() {
        // stp x29, x30, [sp, #-0x10]!; mov x29, sp; mov w9, #0x1000; bl +0x1000; sub sp, sp, #0x1000; ldr x0, [sp, #0x1010]; add sp, sp, #0x1000; ldp x29, x30, [sp], #0x10; ret
        let probed = arm64_bytes(&[
            0xA9BF_7BFD,
            0x9100_03FD,
            0x5282_0009,
            0x9400_0400,
            0xD140_07FF,
            0xF948_0BE0, // ldr x0, [sp, #0x1010] (wait: 0x1010/8 = 0x202 -> imm12=0x202 -> 0xF9480BE0)
            0x9140_07FF,
            0xA8C1_7BFD,
            0xD65F_03C0,
        ]);
        assert_eq!(read(&probed, 0x1000, Abi::Arm64, |at| at == 0x200C), Ok(9));

        // Indexed stack read: ldr x0, [sp, x8]
        let indexed = arm64_bytes(&[0xF868_6BE0, 0xD65F_03C0]);
        assert_eq!(
            read(&indexed, 0x1000, Abi::Arm64, no_probe),
            Err(Refusal::IndexedStackRead(0x1000))
        );

        // Tail jump outside function: b +0x100
        let tail = arm64_bytes(&[0x1400_0040, 0xD65F_03C0]);
        assert_eq!(
            read(&tail, 0x1000, Abi::Arm64, no_probe),
            Err(Refusal::TailJump {
                at: 0x1000,
                target: 0x1100
            })
        );

        // Undecodable udf
        let udf = arm64_bytes(&[0x0000_0000, 0xD65F_03C0]);
        assert_eq!(
            read(&udf, 0x1000, Abi::Arm64, no_probe),
            Err(Refusal::Undecodable(0x1000))
        );
    }

    #[test]
    fn arm64_follows_a_tail_jump_only_after_the_frame_is_restored() {
        // stp x29, x30, [sp, #-0x20]!; mov x29, sp; ldr x0, [x29, #0x20]; ldp x29, x30, [sp], #0x20; b +0x1000
        let restored = arm64_bytes(&[0xA9BE_7BFD, 0x9100_03FD, 0xF940_13A0, 0xA8C2_7BFD, 0x1400_0400]);
        for (target_reads, expected) in [(8, 9), (10, 10)] {
            assert_eq!(
                read_arm64(&restored, 0x1000, no_probe, |_| None, &|to| (to == 0x2010)
                    .then_some(target_reads)),
                Ok(expected)
            );
        }
        // The same without the ldp, so the frame is still up.
        let framed = arm64_bytes(&[0xA9BE_7BFD, 0x9100_03FD, 0x1400_0400]);
        assert_eq!(
            read_arm64(&framed, 0x1000, no_probe, |_| None, &|_| Some(8)),
            Err(Refusal::TailJump {
                at: 0x1008,
                target: 0x2008
            })
        );
    }

    #[test]
    fn the_macos_image_has_darwin_chkstk_and_checks_typing() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_MACHO") else {
            return;
        };
        let got = image
            .macho_got_symbol(b"___chkstk_darwin")
            .expect("___chkstk_darwin in __got");
        assert!(super::stack_probe(&image, Abi::Arm64)(got));
        let loc = image.locations_at_column(b"ops/typing.rs", 14);
        assert!(!loc.is_empty());
        let site = image.lea_refs(loc[0])[0];
        let entry = image.function_start(site).unwrap();
        assert_eq!(super::forwards(&image, entry, 6), Ok(()));
    }
}
