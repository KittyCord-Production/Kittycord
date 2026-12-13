//! What draws the server list's entries.

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Index,
      Isa,
      Native,
      Op,
      Reg,
      Step,
      Value,
      flow,
   },
   locate::x86_frame,
   one,
};

/// Home's element id, the server list's first entry.
pub const HOME: &[u8] = b"rail-home";
/// A server folder's element id.
pub const FOLDER: &[u8] = b"rail-folder";
/// The list's element id, which the server list's render names it with.
pub const LIST: &[u8] = b"rail-list";
/// The list state's source, whose `RefCell` borrow panics `remeasure` names.
const LIST_SOURCE: &str = "virtual_list/state.rs";
/// The places that draw an entry, all in the server list's own code with its
/// `Rail`: the list's closure and two others that look an entry up first,
/// which macOS builds fold into one. Build 101557 draws through five closures,
/// one per kind of entry.
const ENTRY_CALLERS: std::ops::RangeInclusive<usize> = 2..=5;
/// What a hashbrown table's control bytes span past its bucket mask: one, and
/// a group, 16 bytes with SSE2 on x86-64 and 8 on arm64.
const fn ctrl_tail(isa: Isa) -> isize {
   if matches!(isa, Isa::Aarch64) { 9 } else { 17 }
}

/// The server list's `ListState`, and the method that forgets the heights it
/// measured for its entries.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct List {
   /// `fn(out: &mut Div, &Rail, window, cx) -> out`, the server list's render.
   pub render:    usize,
   /// Where `Rail` keeps its `ListState`, a pointer to the box of an
   /// `Rc<RefCell<_>>`.
   pub field:     isize,
   /// Where that box keeps the `RefCell`'s borrow count.
   pub borrow:    isize,
   /// `ListState::remeasure(&self)`, which lays every entry out anew.
   pub remeasure: usize,
}

/// `fn(out: &mut AnyElement, &Rail, index: usize, u32, bool, window, cx) ->
/// out`, which draws the server list's entry `index`: Home first, then the
/// notifications, the servers and the folders.
///
/// It is the one function that loads both Home's and a folder's element ids,
/// with `ENTRY_CALLERS` callers.
pub fn item(ix: &Index<'_>) -> Found<usize> {
   let home = loader(ix, HOME)?;
   let folder = loader(ix, FOLDER)?;
   // Build 2383 draws folders in a callee of the entry's own.
   let outlined = || {
      ix.func(folder)
         .is_ok_and(|folder| folder.callers().iter().all(|caller| caller.start == home))
   };
   if home != folder && !outlined() {
      return Err(format!(
         "Home is drawn by {home:#x} and folders by {folder:#x}"
      ));
   }
   let callers = ix.func(home)?.callers().len();
   if !ENTRY_CALLERS.contains(&callers) {
      return Err(format!(
         "the server list entries have {callers} callers, not {ENTRY_CALLERS:?}"
      ));
   }
   crate::locate::entry_hookable(ix, home)?;
   Ok(home)
}

/// The server list's render, the field its `ListState` sits in and the
/// method that forgets the heights it measured.
///
/// The render calls a few of the list's methods with the field's address.
/// Each opens with the `RefCell`'s borrow check. Among the functions in
/// `LIST_SOURCE`, `remeasure` is the one that borrows the state mutably and
/// fills a table's control bytes with `0xFF`, emptying the heights it keeps.
pub fn list(ix: &Index<'_>) -> Found<List> {
   let render = loader(ix, LIST)?;
   ix.func(render)?
      .callers()
      .one("the server list render's caller")?;
   let this = ix.isa.slot_arg(0).ok_or("no register for self")?;
   let first = ix.isa.arg(0).ok_or("no register for the first argument")?;
   // `first = &self.field`, then a call with it.
   let mut field_arg = None;
   let mut methods = Vec::new();
   flow::follow(
      ix.isa,
      &ix.func(render)?.flat_steps(),
      this,
      |step, holds| {
         match step.op {
            Op::Offset { reg, base, offset } if reg == first && holds(base) => {
               field_arg = Some(offset);
            },
            Op::Call(called) => {
               let target = through_thunk(ix, called);
               if let Some(field) = field_arg.take()
                  && let Some((borrow, ..)) = borrows(ix, target)
               {
                  methods.push((field, borrow, target));
               }
            },
            _ if flow::calls(step) || step.writes & 1 << first != 0 => field_arg = None,
            _ => {},
         }
      },
   );
   let mut fields = methods.iter().map(|m| (m.0, m.1)).collect::<Vec<_>>();
   fields.sort_unstable();
   fields.dedup();
   let (field, borrow) = one("the server list's list field", &fields)?;
   let found = ix
      .source(LIST_SOURCE)
      .iter()
      .filter(|func| {
         borrows(ix, func.start).is_some_and(|(offset, mutable, state)| {
            mutable && offset == borrow && clears(ix, &func.steps(), state)
         })
      })
      .map(|func| func.start)
      .collect::<Vec<usize>>();
   let remeasure = one("the server list's remeasure", &found)?;
   crate::locate::entry_hookable(ix, render)?;
   Ok(List {
      render,
      field,
      borrow,
      remeasure,
   })
}

/// Where a method of a `ListState` keeps its `RefCell`'s borrow count,
/// whether it borrows mutably, and the register holding the state: `s =
/// [self]`, then `[s+b]` checked against 0 and set to -1, or loaded and
/// checked against `isize::MAX`. Both checks read through `s`, so they stop at
/// its first write or call.
fn borrows(ix: &Index<'_>, func: usize) -> Option<(isize, bool, Reg)> {
   let first = ix.isa.arg(0)?;
   let head = ix.func(func).ok()?.head(24);
   let at = head.iter().position(
      |step| matches!(step.op, Op::Load { base, offset: 0, size: 8, .. } if base == first),
   )?;
   let Op::Load { reg: state, .. } = head[at].op else {
      return None;
   };
   let rest = until_written(&head[at + 1..head.len().min(at + 6)], state);
   if let Op::CmpMem {
      base,
      offset,
      size: 8,
      value: 0,
   } = rest.first()?.op
      && base == state
      && rest.iter().any(|step| {
         step.op
            == Op::Store {
               value: Value::Imm(u64::MAX),
               base: state,
               offset,
               size: 8,
            }
      })
   {
      return Some((offset, true, state));
   }
   // arm64 may load the `isize::MAX` it compares with before the count.
   let count_at = rest
      .iter()
      .position(|step| matches!(step.op, Op::Load { base, size: 8, .. } if base == state))?;
   let Op::Load {
      reg: count, offset, ..
   } = rest[count_at].op
   else {
      return None;
   };
   if compared_to_max(ix, rest, count_at, count) {
      Some((offset, false, state))
   } else if taken_if_zero(&rest[count_at + 1..], count, state, offset) {
      Some((offset, true, state))
   } else {
      None
   }
}

/// Whether arm64 code takes the borrow count `[state + offset]` it loaded into
/// `count`: `cbnz count` away, then -1 stored back through a register.
fn taken_if_zero(steps: &[Step], count: Reg, state: Reg, offset: isize) -> bool {
   let Some((first, rest)) = steps.split_first() else {
      return false;
   };
   matches!(first.native, Native::Arm64(Insn::Cbz { rt, nonzero: true, .. }) if rt == count)
      && rest.windows(2).any(|pair| {
         matches!(pair[0].op, Op::Imm { reg, value: u64::MAX }
            if pair[1].op == Op::Store { value: Value::Reg(reg), base: state, offset, size: 8 })
      })
}

/// Whether `count`, loaded at `steps[count_at]`, is compared with
/// `isize::MAX` set in another register, before either changes.
fn compared_to_max(ix: &Index<'_>, steps: &[Step], count_at: usize, count: Reg) -> bool {
   let after = until_written(&steps[count_at + 1..], count);
   after.iter().enumerate().any(|(at, cmp)| {
      let before = &steps[..count_at + 1 + at];
      before.iter().enumerate().any(|(set, step)| {
         matches!(step.op, Op::Imm { reg: max, value } if value == isize::MAX as u64
            && before[set + 1..].iter().all(|step| step.writes & 1 << max == 0)
            && compares(ix, cmp, count, max))
      })
   })
}

/// Whether `step` is a `cmp` of registers `a` and `b`, either way round.
fn compares(ix: &Index<'_>, step: &Step, a: Reg, b: Reg) -> bool {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Mnemonic,
      Register,
   };
   let operands = match step.native {
      Native::Arm64(Insn::CmpReg { rn, rm, wide: true }) => (Some(rn), Some(rm)),
      Native::X86(Mnemonic::Cmp) => {
         let Some(code) = ix.image.read(step.at, usize::from(step.len)) else {
            return false;
         };
         let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
         let gpr = |register: Register| {
            let full = register.full_register();
            Some(full)
               .filter(|full| full.is_gpr64())
               .and_then(|full| Reg::try_from(full.number()).ok())
         };
         (gpr(insn.op0_register()), gpr(insn.op1_register()))
      },
      _ => return false,
   };
   operands == (Some(a), Some(b)) || operands == (Some(b), Some(a))
}

/// Whether `steps` empty a hashbrown table kept in the state, as
/// `RawTable::clear` does: `memset(ctrl, 0xFF, bucket_mask + ctrl_tail)` with
/// `ctrl = [s + c]` and `bucket_mask = [s + c + 8]`, `s` the borrowed state.
/// `s` holds the state from the borrow to the call, with no call before it, and
/// each argument keeps its value until the call.
fn clears(ix: &Index<'_>, steps: &[Step], state: Reg) -> bool {
   let (Some(first), Some(table), Some(fill), Some(len)) =
      (ix.isa.arg(0), ix.isa.arg(0), ix.isa.arg(1), ix.isa.arg(2))
   else {
      return false;
   };
   let Some(borrow) = steps.iter().position(|step| {
      matches!(step.op, Op::Load { reg, base, offset: 0, size: 8 } if reg == state && base == first)
   }) else {
      return false;
   };
   let kept = |from: usize, to: usize, reg: Reg| {
      steps[from + 1..to]
         .iter()
         .all(|step| step.writes & 1 << reg == 0)
   };
   steps.iter().enumerate().skip(borrow + 1).any(|(at, step)| {
      if !matches!(step.op, Op::Imm { reg, value: 0xFF } if reg == fill) {
         return false;
      }
      let Some(call) = steps[at + 1..steps.len().min(at + 5)]
         .iter()
         .position(flow::calls)
         .map(|after| at + 1 + after)
      else {
         return false;
      };
      if steps[borrow + 1..call].iter().any(flow::calls) || !kept(borrow, call, state) {
         return false;
      }
      let from = at.saturating_sub(8).max(borrow + 1);
      let find = |want: &dyn Fn(Op) -> bool| (from..call).rev().find(|&i| want(steps[i].op));
      let Some(ctrl_at) = find(
         &|op| matches!(op, Op::Load { reg, base, size: 8, .. } if reg == table && base == state),
      ) else {
         return false;
      };
      let Op::Load { offset: ctrl, .. } = steps[ctrl_at].op else {
         return false;
      };
      let Some(len_at) = find(
         &|op| matches!(op, Op::Offset { reg, offset, .. } if reg == len && offset == ctrl_tail(ix.isa)),
      ) else {
         return false;
      };
      let Op::Offset { base: mask, .. } = steps[len_at].op else {
         return false;
      };
      let Some(mask_at) = (from..len_at).rev().find(|&i| {
         steps[i].op
            == Op::Load {
               reg:    mask,
               base:   state,
               offset: ctrl + 8,
               size:   8,
            }
      }) else {
         return false;
      };
      kept(ctrl_at, call, table)
         && kept(len_at, call, len)
         && kept(at, call, fill)
         && kept(mask_at, len_at, mask)
   })
}

/// Where the `jmp [slot]` thunk at `target` leads, or `target` itself.
fn through_thunk(ix: &Index<'_>, target: usize) -> usize {
   let Ok(func) = ix.func(target) else {
      return target;
   };
   // macOS thunks open `push rbp; mov rbp, rsp; pop rbp` before the jump.
   let head = func.head(4);
   let jump = match x86_frame(ix, &head) {
      0 => head.first(),
      frame => {
         head
            .get(frame + 1)
            .filter(|_| ix.image.read(head[frame].at, 1) == Some(&[0x5D][..]))
      },
   };
   match jump.map(|step| step.op) {
      Some(Op::Jump(tail)) if !(func.start..func.end).contains(&tail) => tail,
      _ => target,
   }
}

/// `steps` up to the first call or write to `reg`.
fn until_written(steps: &[Step], reg: Reg) -> &[Step] {
   let end = steps
      .iter()
      .position(|step| flow::calls(step) || step.writes & 1 << reg != 0)
      .unwrap_or(steps.len());
   &steps[..end]
}

/// The one function loading `key`. Ids sit back to back without a NUL, so
/// this counts loads of the id's first byte, as `counts` does.
pub(crate) fn loader(ix: &Index<'_>, key: &[u8]) -> Found<usize> {
   let name = String::from_utf8_lossy(key);
   let mut funcs = ix
      .text(key)
      .into_iter()
      .flat_map(|at| ix.loads_of(at..at + 1))
      .map(|(site, _)| {
         ix.function(site)
            .map(|func| func.start)
            .ok_or_else(|| format!("the {name} load at {site:#x} is in no function"))
      })
      .collect::<Found<Vec<_>>>()?;
   funcs.sort_unstable();
   funcs.dedup();
   one(&format!("{name} loader"), &funcs)
}
