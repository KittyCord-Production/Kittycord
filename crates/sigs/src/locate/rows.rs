//! The member and DM list rows, where `phoenix.ui.addMemberDecoration` draws.
//!
//! x86 hooks the `Div::child` calls adding the name through islands, arm64
//! the name closure and the DM row at their entries.

use iced_x86::{
   Decoder,
   DecoderOptions,
   Instruction,
   Mnemonic,
   OpKind,
   Register,
};
use phoenix_hook::arm64::Insn;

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
   },
   locate::{
      Frame,
      regs_of,
   },
};

const MEMBER_ID: &[u8] = b"member-{}-{}";
const DM_NAME_BOX: &[u8] = b"dm-name-bounds";
const DM_STATUS: &[u8] = b"dm-status";
/// Discord's text style for member and author names, which `header::name_style`
/// reads from the message header.
const NAME_STYLE: u64 = 19;
/// How many steps before a call its arguments are set.
const NEAR: usize = 12;
/// How far from formatting `member-{}-{}` a row loads the id, which 101557
/// hashes into the element id first.
const ID_REACH: usize = 32;
const CALL_REACH: usize = 40;
const CHILD_REACH: usize = 400;
const ENV_REACH: isize = 0x80;
/// The callee-saved registers a System V closure keeps its environment in.
const SAVED: [(Reg, Register); 5] = [
   (3, Register::RBX),
   (12, Register::R12),
   (13, Register::R13),
   (14, Register::R14),
   (15, Register::R15),
];

/// The member list's row renderer, the function formatting `member-{}-{}`,
/// or with [`MemberName::Builder`] the function building the member's name.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MemberRow {
   pub func:   usize,
   pub name:   MemberName,
   /// Integer argument index for the outer row's Window, verified at `current_view`.
   pub window: Option<usize>,
}

/// Where the member's name joins its row.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum MemberName {
   /// The name closure's `Div::child(sret, div, &name)` calls, one per branch.
   /// `[frame+closure_slot]` holds the environment, or `frame` is it, and
   /// `[env+env]` points at the member's user id.
   Calls {
      sites:        Vec<usize>,
      frame:        Frame,
      closure_slot: Option<usize>,
      env:          usize,
   },
   /// The name closure, `(sret: x8, row: x0, env: x1) -> Div`, whose
   /// `[env+env]` points at the member's user id.
   Closure { closure: usize, env: usize },
   /// Every call to the row's name builder, `(user id, ..) -> node`, which
   /// reads `stack_args` words of arguments from the stack, and after each the
   /// call adding its node to the row, `(row, &parts) -> row`.
   Builder {
      sites:      Vec<usize>,
      stack_args: usize,
      adds:       Vec<usize>,
   },
}

/// The DM list's row renderer and its call adding the name box. The
/// recipient is an `Option<UserId>`, `[some]` its tag and `[user]` its id.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct DmRow {
   pub func:      usize,
   pub site:      usize,
   pub some:      usize,
   pub user:      usize,
   pub recipient: Recipient,
   /// x86 offset of the Window spill in the frame handed to the name hook.
   pub window: Option<usize>,
}

/// What [`DmRow`]'s `some` and `user` are offsets into.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum Recipient {
   /// The frame the island at the call hands the detour.
   Frame(Frame),
   /// The row's props, its second argument. `child` is
   /// `Div::child::<AnyElement>`, matched by its return to the call.
   Props { child: usize },
}

/// The member list's other row renderer where [`MemberName::Calls`] rows are
/// GPUI views: a row with no activity or status skips the view and builds a
/// node, adding the name to its row with `(row, name) -> row`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct NodeRow {
   pub add:   usize,
   /// `[frame+id]` holds the member's user id at `add`.
   pub frame: Frame,
   pub id:    usize,
}

/// A function's steps with the registers before each.
struct Code {
   steps: Vec<Step>,
   regs:  Vec<Regs>,
}

impl Code {
   fn new(ix: &Index<'_>, steps: Vec<Step>) -> Self {
      let regs = regs_of(ix, &steps);
      Self { steps, regs }
   }

   /// Where `[base+offset]` is at `steps[at]`, from the stack pointer at entry.
   fn stack(&self, at: usize, base: Reg, offset: isize) -> Option<isize> {
      match self.regs[at][usize::from(base)] {
         Val::Stack(addr) => Some(addr + offset),
         _ => None,
      }
   }
}

/// Locates [`MemberRow`]: the row stores the address of the id slot it
/// formats `member-{}-{}` from in the environment of the closure adding the
/// name.
pub fn member_row(ix: &Index<'_>) -> Found<MemberRow> {
   let isa = ix.isa;
   let (Some(env_arg), Some(id_arg)) = (isa.slot_arg(1), isa.slot_arg(2)) else {
      return Err("no argument registers".to_owned());
   };
   let anchors = ix.text(MEMBER_ID);
   // Other views format the same id, but only the list's row hands it to the
   // closure adding the name.
   crate::locate::one_decoded("member row", loaders(ix, &anchors), |func| {
      member_row_in(ix, func, &anchors, env_arg, id_arg)
   })
   .or_else(|err| name_builder(ix, &anchors).map_err(|_| err))
}

/// Locates [`MemberName::Builder`]: each row loads its user id from a frame
/// slot next to formatting `member-{}-{}`, itself or through a helper, and
/// hands the same slot to one name builder as its first argument.
fn name_builder(ix: &Index<'_>, anchors: &[usize]) -> Found<MemberRow> {
   let first = ix.isa.arg(0).ok_or("no argument registers")?;
   let formatters = loaders(ix, anchors);
   let starts = formatters.iter().map(|func| func.start).collect::<Vec<_>>();
   let mut rows = formatters
      .iter()
      .flat_map(|func| func.flat_callers().iter().copied().collect::<Vec<_>>())
      .chain(formatters.iter().copied())
      .collect::<Vec<_>>();
   rows.sort_unstable_by_key(|func| func.start);
   rows.dedup_by_key(|func| func.start);
   let mut builders = rows
      .iter()
      .flat_map(|row| handed_id(ix, row, anchors, &starts, first))
      .collect::<Vec<_>>();
   builders.sort_unstable();
   let mut counts = builders
      .chunk_by(|a, b| a == b)
      .map(|run| (run.len(), run[0]))
      .collect::<Vec<_>>();
   // A style setter on 2.0.101321's Linux build takes the same slot in as many
   // rows, and is called from many other places too, as 101557's element id
   // hashing is.
   let only_rows = |&(rows, builder): &(usize, usize)| {
      ix.func(builder).is_ok_and(|func| func.flat_call_sites().len() == rows)
   };
   if counts.iter().any(only_rows) {
      counts.retain(only_rows);
   }
   let most = counts.iter().map(|&(rows, _)| rows).max().unwrap_or(0);
   let leaders = counts
      .into_iter()
      .filter(|&(rows, _)| rows == most && rows >= 2)
      .collect::<Vec<_>>();
   let &[(_, builder)] = &leaders[..] else {
      return Err(format!(
         "member name builder matched {} times",
         leaders.len()
      ));
   };
   let func = ix.func(builder)?;
   let sites = func.flat_call_sites();
   let mut adds = Vec::new();
   for row in func.flat_callers().iter() {
      let code = Code::new(ix, row.flat_steps());
      for built in (0..code.steps.len()).filter(|&at| callee(&code.steps[at]) == Some(builder)) {
         let add = adds_name(ix.isa, &code, built)
            .or_else(|| adds_kept_name(ix.isa, &code, built))
            .ok_or_else(|| {
               format!(
                  "no row adds the member name built at {:#x}",
                  code.steps[built].at
               )
            })?;
         // arm64 hooks the adds at their entries.
         if let Some(target) = callee(&code.steps[add]) {
            super::entry_hookable(ix, target)?;
         }
         adds.push(code.steps[add].at);
      }
   }
   if matches!(ix.isa, Isa::X86_64 { .. })
      && let Some(site) = sites
         .iter()
         .chain(&adds)
         .find(|&&site| !matches!(ix.image.read(site, 2), Some([0xE8, _] | [0xFF, 0x15])))
   {
      return Err(format!("member name call at {site:#x} cannot be hooked"));
   }
   super::entry_hookable(ix, builder)?;
   let registers = (0..16).take_while(|&n| ix.isa.arg(n).is_some()).count();
   let stack_args = super::stack_arity(ix, &func).map_or(0, |args| args - registers);
   Ok(MemberRow {
      func:   builder,
      name:   MemberName::Builder {
         sites,
         stack_args,
         adds,
      },
      window: None,
   })
}

/// The functions `row` calls with the id it formats `member-{}-{}` from, by
/// value as their first argument, apart from the formatting itself.
fn handed_id(
   ix: &Index<'_>,
   row: &Func<'_>,
   anchors: &[usize],
   formatters: &[usize],
   first: Reg,
) -> Vec<usize> {
   let code = Code::new(ix, row.flat_steps());
   let uses = code
      .steps
      .iter()
      .enumerate()
      .filter(|(_, step)| {
         loaded(step).is_some_and(|target| anchors.contains(&target))
            || callee(step).is_some_and(|target| formatters.contains(&target))
      })
      .map(|(at, _)| at)
      .collect::<Vec<_>>();
   let within = |at: usize, reach: usize| {
      uses
         .iter()
         .any(|&used| at + reach >= used && at <= used + reach)
   };
   let formats = |at: usize| within(at, NEAR);
   let ids = (0..code.steps.len())
      .filter(|&at| within(at, ID_REACH))
      .filter_map(|at| {
         let (_, base, offset) = load(&code.steps[at])?;
         code.stack(at, base, offset)
      })
      .collect::<Vec<_>>();
   let mut called = code
      .steps
      .iter()
      .enumerate()
      .filter(|&(at, _)| !formats(at))
      .filter_map(|(at, step)| {
         let target = callee(step).filter(|target| !formatters.contains(target))?;
         match code.regs[at][usize::from(first)] {
            Val::Spilled { slot, bias: 0 } if ids.contains(&slot) => Some(target),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   called.sort_unstable();
   called.dedup();
   called
}

/// The call adding the node the builder call at `built` returned to the row:
/// the row spills the node, copies it into a frame struct, and hands the
/// struct's address to the next call as its second argument. Linux
/// 2.0.100825 keeps the node in a callee-saved register instead, storing it
/// into the struct straight from there.
fn adds_name(isa: Isa, code: &Code, built: usize) -> Option<usize> {
   let second = isa.arg(1)?;
   let end = code.steps.len();
   let stored_within = |from: usize, reach: usize, reg: Reg| {
      (from + 1..end.min(from + reach))
         .take_while(|&at| at == from + 1 || code.steps[at - 1].writes & 1 << reg == 0)
         .find_map(|at| {
            let (value, base, offset) = store(&code.steps[at])?;
            (value == reg)
               .then(|| code.stack(at, base, offset))
               .flatten()
               .map(|slot| (at, slot))
         })
   };
   let stored = |from: usize, reg: Reg| stored_within(from, NEAR, reg);
   let reloaded = || {
      let (spilled, slot) = stored(built, isa.ret())?;
      (spilled + 1..end.min(spilled + CHILD_REACH)).find_map(|at| {
         let (reg, base, offset) = load(&code.steps[at])?;
         (code.stack(at, base, offset) == Some(slot)).then_some((at, reg))
      })
   };
   let held = || {
      (built + 1..end.min(built + NEAR)).find_map(|at| {
         match code.steps[at].op {
            Op::Move { dst, src }
               if src == isa.ret() && SAVED.iter().any(|&(reg, _)| reg == dst) =>
            {
               Some((at, dst))
            },
            _ => None,
         }
      })
   };
   let (copied, field) = reloaded()
      .and_then(|(loaded, reg)| stored(loaded, reg))
      .or_else(|| {
         let (moved, reg) = held()?;
         stored_within(moved, CHILD_REACH, reg)
      })?;
   (copied + 1..end.min(copied + CALL_REACH))
      .find(|&at| callee(&code.steps[at]).is_some())
      .filter(|&at| {
         matches!(code.regs[at][usize::from(second)], Val::Stack(start) if (0..0x40).contains(&(field - start)))
      })
}

/// [`adds_name`] where macOS 2.0.100825 keeps the node in a callee-saved
/// register instead of spilling it, and copies it from there into the parts.
fn adds_kept_name(isa: Isa, code: &Code, built: usize) -> Option<usize> {
   if isa != Isa::Aarch64 {
      return None;
   }
   let second = isa.arg(1)?;
   let end = code.steps.len();
   let (moved, kept) = (built + 1..end.min(built + NEAR)).find_map(|at| {
      match code.steps[at].op {
         Op::Move { dst, src } if src == isa.ret() && (19..=28).contains(&dst) => Some((at, dst)),
         _ => None,
      }
   })?;
   let mut field = None;
   for at in moved + 1..end.min(moved + CHILD_REACH) {
      if let Some((value, base, offset)) = store(&code.steps[at])
         && value == kept
         && let Some(slot) = code.stack(at, base, offset)
      {
         field = Some((at, slot));
         break;
      }
      if code.steps[at].writes & 1 << kept != 0 {
         return None;
      }
   }
   let (copied, field) = field?;
   (copied + 1..end.min(copied + CALL_REACH))
      .find(|&at| callee(&code.steps[at]).is_some())
      .filter(|&at| {
         matches!(code.regs[at][usize::from(second)], Val::Stack(start) if (0..0x40).contains(&(field - start)))
      })
}

/// [`member_row`] in one function loading the id template.
fn member_row_in(
   ix: &Index<'_>,
   func: Func<'_>,
   anchors: &[usize],
   env_arg: Reg,
   id_arg: Reg,
) -> Found<MemberRow> {
   let isa = ix.isa;
   let code = Code::new(ix, func.flat_steps());
   let template = code
      .steps
      .iter()
      .position(|step| loaded(step).is_some_and(|target| anchors.contains(&target)))
      .ok_or("member row template load not found")?;
   let id = (template.saturating_sub(NEAR)..template)
      .rev()
      .find(|&at| code.steps[at].writes & 1 << id_arg != 0)
      .and_then(|at| {
         let (reg, base, offset) = load(&code.steps[at])?;
         code.stack(at, base, offset).filter(|_| reg == id_arg)
      })
      .ok_or("member row id slot not found")?;
   let mut found = Vec::new();
   for (at, step) in code.steps.iter().enumerate() {
      let Some((value, base, offset)) = store(step) else {
         continue;
      };
      let Some(field) = code.stack(at, base, offset) else {
         continue;
      };
      if code.regs[at][usize::from(value)] != Val::Stack(id) {
         continue;
      }
      found.extend(
         (at + 1..code.steps.len().min(at + CALL_REACH)).find_map(|call| {
            let closure = callee(&code.steps[call])?;
            let env = field - code.stack(call, env_arg, 0)?;
            (1..=ENV_REACH)
               .contains(&env)
               .then_some((closure, env.cast_unsigned()))
         }),
      );
   }
   found.sort_unstable();
   found.dedup();
   let mut rows = found
      .into_iter()
      .filter_map(|(closure, env)| {
         let name = match isa {
            Isa::X86_64 { win64 } => name_calls(ix, closure, win64, env).ok()?,
            _ => reads_user(ix, closure, env).then_some(MemberName::Closure { closure, env })?,
         };
         Some(MemberRow {
            func: func.start,
            name,
            window: None,
         })
      })
      .collect::<Vec<_>>();
   match rows.len() {
      1 => {
         let mut row = rows.remove(0);
         row.window = super::entry_hookable(ix, func.start)
            .and_then(|()| super::gpui::current_view(ix))
            .ok()
            .and_then(|view| super::gpui::direct_arg(ix, &code.steps, view));
         Ok(row)
      },
      count => Err(format!("member name closure matched {count} times")),
   }
}

/// The closure's `Div::child` calls adding the element its name row was
/// returned into, in every branch. Styled names first wrap the name from the
/// environment with the same `Div::child`, which those calls skip.
fn name_calls(ix: &Index<'_>, closure: usize, win64: bool, env: usize) -> Found<MemberName> {
   let isa = ix.isa;
   let env_arg = isa.slot_arg(1).ok_or("no argument registers")?;
   let (frame_reg, frame) = x86_frame(win64);
   let code = Code::new(ix, ix.func(closure)?.steps());
   let (saved, held, frame, closure_slot) = code
      .steps
      .iter()
      .enumerate()
      .take(NEAR + 4)
      .find_map(|(at, step)| {
         if let Op::Move { dst, src } = step.op
            && src == env_arg
         {
            let &(_, register) = SAVED.iter().find(|&&(reg, _)| reg == dst)?;
            return Some((at, Some(dst), Frame::Reg(register), None));
         }
         let (value, base, offset) = store(step)?;
         let slot = usize::try_from(offset).ok()?;
         (value == env_arg && base == frame_reg).then_some((at, None, frame, Some(slot)))
      })
      .ok_or("member name closure keeps no environment")?;
   let calls = (0..code.steps.len())
      .filter_map(|at| Some((at, callee(&code.steps[at])?, code.stack(at, env_arg, 0)?)))
      .filter(|&(at, _, slot)| {
         // macOS copies each half as two 8-byte stores.
         let copied = |half: isize| {
            (at.saturating_sub(NEAR)..at).any(|copy| {
               let stored = match (vector(ix, &code.steps[copy]), store(&code.steps[copy])) {
                  (Some((false, _, base, offset)), _) | (_, Some((_, base, offset))) => {
                     code.stack(copy, base, offset)
                  },
                  _ => None,
               };
               stored == Some(slot + half)
            })
         };
         copied(0) && copied(16)
      })
      .collect::<Vec<_>>();
   let &(_, child, _) = calls.first().ok_or("member name adds no element")?;
   let sites = calls
      .iter()
      .filter(|&&(at, target, slot)| {
         (target == child || same_code(ix, target, child))
            && hookable(ix, &code.steps[at])
            && returned_into(ix, &code, 0, at, slot, false).is_some()
      })
      .map(|&(at, ..)| at)
      .collect::<Vec<_>>();
   let &last = sites.last().ok_or("member name calls not found")?;
   if let Some(reg) = held {
      let between = code
         .steps
         .get(saved + 1..last)
         .ok_or("member name calls precede the environment save")?;
      if between.iter().any(|step| step.writes & 1 << reg != 0) {
         return Err("member name closure overwrites its environment".to_owned());
      }
   }
   Ok(MemberName::Calls {
      sites: sites.into_iter().map(|at| code.steps[at].at).collect(),
      frame,
      closure_slot,
      env,
   })
}

/// Whether `closure`, of 100 instructions or more, reads the user id behind
/// `[x1+env]`.
fn reads_user(ix: &Index<'_>, closure: usize, env: usize) -> bool {
   let Ok(func) = ix.func(closure) else {
      return false;
   };
   let steps = func.flat_steps();
   let mut reads = false;
   let mut index = 0;
   flow::follow(ix.isa, &steps, 1, |step, holds| {
      index += 1;
      let Some((ptr, base, offset)) = load(step) else {
         return;
      };
      if !holds(base) || offset.cast_unsigned() != env {
         return;
      }
      for next in steps[index..].iter().take(4) {
         if matches!(load(next), Some((_, base, 0)) if base == ptr) {
            reads = true;
         }
         if next.writes & 1 << ptr != 0 || flow::calls(next) {
            break;
         }
      }
   });
   func.size() / 4 >= 100 && reads
}

/// Locates [`NodeRow`] in the function formatting `member-{}-{}` besides
/// `view_row`.
pub fn node_row(ix: &Index<'_>, view_row: usize) -> Found<NodeRow> {
   let Isa::X86_64 { win64 } = ix.isa else {
      return Err("node rows are located on x86 only".to_owned());
   };
   let anchors = ix.text(MEMBER_ID);
   let rows = loaders(ix, &anchors)
      .into_iter()
      .filter(|func| func.start != view_row)
      .collect::<Vec<_>>();
   let [func] = rows[..] else {
      return Err(format!("member node row matched {} times", rows.len()));
   };
   let code = Code::new(ix, func.flat_steps());
   let id = node_row_id(ix.isa, &code, &anchors)?;
   let add = node_row_add(ix.isa, &code)?;
   if !hookable(ix, &code.steps[add]) {
      return Err(format!("member node name add at {:#x} cannot be hooked", code.steps[add].at));
   }
   let (frame_reg, frame) = x86_frame(win64);
   let Val::Stack(base) = code.regs[add][usize::from(frame_reg)] else {
      return Err("member node row frame unknown at its name add".to_owned());
   };
   let id = usize::try_from(id - base).map_err(|_| "member node row id below its frame")?;
   Ok(NodeRow {
      add: code.steps[add].at,
      frame,
      id,
   })
}

/// The frame slot of the id the node row formats `member-{}-{}` from: an
/// 8-byte reload handed to the first call after the template, or stored next
/// to it into an inlined formatter's arguments, after the previous call.
fn node_row_id(isa: Isa, code: &Code, anchors: &[usize]) -> Found<isize> {
   let template = code
      .steps
      .iter()
      .position(|step| loaded(step).is_some_and(|target| anchors.contains(&target)))
      .ok_or("member node row template load not found")?;
   let calls = |at: &usize| callee(&code.steps[*at]).is_some();
   let call = (template..code.steps.len())
      .find(calls)
      .ok_or("member node row formats nothing")?;
   let near = template.saturating_sub(NEAR);
   let start = (near..template).rfind(calls).map_or(near, |at| at + 1);
   let handed = (0..6).filter_map(|n| isa.arg(n)).filter_map(|reg| {
      let set = (start..call)
         .rev()
         .find(|&at| code.steps[at].writes & 1 << reg != 0)?;
      let (loaded, base, offset) = load(&code.steps[set])?;
      (loaded == reg).then(|| code.stack(set, base, offset)).flatten()
   });
   let stored = (start..call).filter_map(|at| {
      let (value, ..) = store(&code.steps[at])?;
      match code.regs[at][usize::from(value)] {
         Val::Spilled { slot, bias: 0 } => Some(slot),
         _ => None,
      }
   });
   let mut slots = handed.chain(stored).collect::<Vec<_>>();
   slots.sort_unstable();
   slots.dedup();
   match slots[..] {
      [slot] => Ok(slot),
      _ => Err(format!("member node row id matched {} slots", slots.len())),
   }
}

/// The call adding the name node to its row: the node given the name's text
/// style, followed through the calls returning it restyled, handed alone to
/// a call as its second argument.
fn node_row_add(isa: Isa, code: &Code) -> Found<usize> {
   let (Some(first), Some(second)) = (isa.arg(0), isa.arg(1)) else {
      return Err("no argument registers".to_owned());
   };
   let styled = (0..code.steps.len())
      .filter(|&at| {
         callee(&code.steps[at]).is_some()
            && code.regs[at][usize::from(second)] == Val::Imm(NAME_STYLE)
      })
      .collect::<Vec<_>>();
   let [styled] = styled[..] else {
      return Err(format!("member node name style matched {} times", styled.len()));
   };
   let ret = isa.ret();
   let mut holds = 1_u32 << ret;
   let mut spills = Vec::<isize>::new();
   for at in styled + 1..code.steps.len().min(styled + CHILD_REACH) {
      let step = &code.steps[at];
      let held = |reg: Reg| holds & 1 << reg != 0;
      if callee(step).is_some() {
         let returns = held(first);
         if !returns && held(second) {
            return Ok(at);
         }
         holds &= !isa.caller_saved();
         if returns {
            holds |= 1 << ret;
         }
         continue;
      }
      let alias = match step.op {
         Op::Move { dst, src } if held(src) => Some(dst),
         _ => {
            if let Some((value, base, offset)) = store(step)
               && held(value)
            {
               spills.extend(code.stack(at, base, offset));
            }
            load(step)
               .filter(|&(_, base, offset)| {
                  code.stack(at, base, offset).is_some_and(|slot| spills.contains(&slot))
               })
               .map(|(reg, ..)| reg)
         },
      };
      holds &= !step.writes;
      if let Some(dst) = alias {
         holds |= 1 << dst;
      }
   }
   Err("member node name add not found".to_owned())
}

struct DmRender<'ix> {
   row:      Func<'ix>,
   name_box: Func<'ix>,
   boxes:    Vec<usize>,
   status:   Vec<usize>,
   inlined:  bool,
}

fn dm_render<'ix>(ix: &'ix Index<'_>) -> Found<DmRender<'ix>> {
   let boxes = ix.text(DM_NAME_BOX);
   let name_box = one_loader(ix, &boxes, "DM name box")?;
   let status = ix
      .text(DM_STATUS)
      .into_iter()
      .flat_map(|anchor| ix.loads_of(anchor..anchor + 1))
      .map(|(site, _)| site)
      .collect::<Vec<_>>();
   let loads_status = |func: &Func<'_>| {
      status
         .iter()
         .any(|site| (func.start..func.end).contains(site))
   };
   let inlined = loads_status(&name_box);
   let row = if inlined {
      name_box
   } else {
      name_box.flat_callers().one("DM row")?
   };
   if !loads_status(&row) {
      return Err("DM row does not load dm-status".to_owned());
   }
   Ok(DmRender {
      row,
      name_box,
      boxes,
      status,
      inlined,
   })
}

pub(super) fn dm_app_accessor(ix: &Index<'_>) -> Option<usize> {
   super::gpui::context_app_accessor(ix, &dm_render(ix).ok()?.row)
}

/// Locates [`DmRow`]: the call adding the box built around the recipient's
/// name to the row, which loads `dm-status` for the presence dot. ELF builds
/// inline the box into the row.
pub fn dm_row(ix: &Index<'_>) -> Found<DmRow> {
   let isa = ix.isa;
   let element = isa.slot_arg(1).ok_or("no argument registers")?;
   let DmRender {
      row,
      name_box,
      boxes,
      status,
      inlined,
   } = dm_render(ix)?;
   let code = Code::new(ix, row.flat_steps());
   let box_steps = name_box.flat_steps();
   let anchor = code
      .steps
      .iter()
      .position(|step| {
         if inlined {
            loaded(step).is_some_and(|target| boxes.contains(&target))
         } else {
            callee(step) == Some(name_box.start)
         }
      })
      .ok_or("DM name box not found in its row")?;
   let (call, child) = (anchor + 1..code.steps.len().min(anchor + 1 + CHILD_REACH))
      .find_map(|at| {
         let target = callee(&code.steps[at])?;
         returned_into(ix, &code, anchor, at, code.stack(at, element, 0)?, false)?;
         let inner = if inlined {
            &code.steps[anchor..at]
         } else {
            &box_steps[..]
         };
         let in_box = inner
            .iter()
            .filter_map(callee)
            .any(|other| other == target || same_code(ix, other, target));
         (in_box && is_child(ix, target)).then_some((at, target))
      })
      .ok_or("DM name child call not found")?;
   let in_row = |step: &&Step| (row.start..row.end).contains(&step.at);
   let site = match Some(&code.steps[call]).filter(in_row) {
      Some(step) => step.at,
      None => {
         code.steps[..call]
            .iter()
            .rfind(in_row)
            .ok_or("DM name child call is outlined")?
            .at
            + 4
      },
   };
   let (some, user, recipient, window) = if let Isa::X86_64 { win64 } = isa {
      if !hookable(ix, &code.steps[call]) {
         return Err("DM name child call cannot be hooked".to_owned());
      }
      let (base, frame) = x86_frame(win64);
      let at = code.steps.iter().position(|step| status.contains(&step.at));
      let (some, user) = at
         .and_then(|at| option_user(&code.steps, at, base))
         .ok_or_else(|| format!("DM recipient slots not decoded in {:#x}", row.start))?;
      let window = isa.slot_arg(2)
         .filter(|_| super::gpui::context_app_accessor(ix, &row).is_some())
         .and_then(|incoming| super::gpui::argument_spill(ix, &code.steps, call, base, incoming));
      (some, user, Recipient::Frame(frame), window)
   } else {
      let (some, user) = dm_props(isa, &code.steps)
         .ok_or_else(|| format!("DM recipient props not decoded in {:#x}", row.start))?;
      (some, user, Recipient::Props { child }, None)
   };
   Ok(DmRow {
      func: row.start,
      site,
      some,
      user,
      recipient,
      window,
   })
}

/// Whether `target` can be `Div::child::<AnyElement>`, which on arm64 keeps
/// `x0` and `x8` and converts the child. Windows spills `x0` to the frame.
fn is_child(ix: &Index<'_>, target: usize) -> bool {
   ix.isa != Isa::Aarch64
      || ix.func(target).is_ok_and(|child| {
         let head = child.head(10);
         let keeps = |reg| {
            head.iter().any(|step| {
               match step.op {
                  Op::Move { src, .. } => src == reg,
                  Op::Store {
                     value: Value::Reg(value),
                     base: 29,
                     size: 8,
                     ..
                  } => value == reg,
                  _ => false,
               }
            })
         };
         child.size() / 4 <= 64 && keeps(0) && keeps(8)
      })
}

/// The frame slots after the `dm-status` load at `anchor`: the row copies the
/// option from its props, `mov rax, [r]; mov [frame+some], rax; mov rax,
/// [r+8]; mov [frame+user], rax`, and tests `cmp qword ptr [frame+some], 0`.
fn option_user(steps: &[Step], anchor: usize, base: Reg) -> Option<(usize, usize)> {
   // `(register, frame offset)`. The copies go through `rax` up to build 2383,
   // which uses `rcx`.
   let frame_slot = |found: Option<(Reg, Reg, isize)>| {
      match found? {
         (reg, from, offset) if from == base => Some((reg, offset)),
         _ => None,
      }
   };
   // macOS x86-64 2.0.101056 reloads the id into a register well before the
   // load and stores that register, after an unrelated frame load. A byte
   // load into it in between sits on another branch.
   let held = |reg: Reg| {
      steps[..anchor]
         .iter()
         .rfind(|step| step.writes & 1 << reg != 0 && !matches!(step.op, Op::Load { size: 1, .. }))
         .and_then(|step| frame_slot(load(step)))
   };
   let after = steps.get(anchor..)?.iter().take(8);
   let loaded = after.clone().find_map(|step| frame_slot(load(step)));
   let stored = after.clone().filter_map(|step| {
      let (value, from, _) = store(step)?;
      (from != base).then(|| held(value)).flatten()
   });
   loaded.into_iter().chain(stored).find_map(|(_, user)| {
      let at = steps
         .iter()
         .position(|step| frame_slot(store(step)).is_some_and(|(_, at)| at == user))?;
      let (user_reg, _) = frame_slot(store(&steps[at]))?;
      let (id, from, 8) = load(steps.get(at.checked_sub(1)?)?)? else {
         return None;
      };
      if id != user_reg {
         return None;
      }
      // The tag's load from the props sits just above the id's; 2.0.3 keeps
      // it in a callee-saved register and spills it to the frame later.
      let tag_at = (at.saturating_sub(NEAR)..at - 1)
         .rev()
         .find(|&before| matches!(load(&steps[before]), Some((_, base, 0)) if base == from))?;
      let (tag, props, _) = load(&steps[tag_at])?;
      let some = steps[tag_at + 1..]
         .iter()
         .take_while(|step| step.writes & 1 << tag == 0)
         .find_map(|step| frame_slot(store(step)).filter(|&(reg, _)| reg == tag))
         .map(|(_, some)| some)?;
      let tested = steps.iter().any(|step| {
         step.op
            == Op::CmpMem {
               base,
               offset: some,
               size: 8,
               value: 0,
            }
      });
      (props == from && tested)
         .then_some((usize::try_from(some).ok()?, usize::try_from(user).ok()?))
   })
}

/// The recipient's `Option<UserId>` in the props the row takes in `x1`: the
/// first pair loaded from them whose first word is tested as the tag.
fn dm_props(isa: Isa, steps: &[Step]) -> Option<(usize, usize)> {
   let mut found = None;
   let mut index = 0;
   flow::follow(isa, steps, 1, |step, holds| {
      index += 1;
      let Op::LoadPair {
         regs: [some, _],
         base,
         offset,
         size: 8,
      } = step.op
      else {
         return;
      };
      if found.is_some() || !holds(base) {
         return;
      }
      found = tested(steps, index, some)
         .then(|| usize::try_from(offset).ok())
         .flatten();
   });
   found.map(|offset| (offset, offset + 8))
}

/// Whether `reg` is tested as an `Option` tag within 4 steps of `from`, or
/// of its reload after a spill to the stack while it lives (macOS keeps it in a
/// callee-saved register and spills it long after, Windows spills it below
/// `x29`), or through a register copy while one lives (Windows 2.0.100825
/// keeps it in a callee-saved register and tests a copy 280 steps later).
fn tested(steps: &[Step], from: usize, reg: Reg) -> bool {
   /// Past the 280 steps Windows 2.0.100825 keeps the copy.
   const KEPT: usize = 0x200;
   let within = |from: usize, reg: Reg| {
      for step in steps.iter().skip(from).take(4) {
         if matches!(step.native, Native::Arm64(Insn::Tbz { rt, bit: 0, .. } | Insn::Cbz { rt, .. }) if rt == reg)
         {
            return true;
         }
         if step.writes & 1 << reg != 0 || flow::calls(step) {
            return false;
         }
      }
      false
   };
   let live = |step: &&Step| {
      step.writes & 1 << reg == 0
         && !(flow::calls(step) && Isa::Aarch64.caller_saved() & 1 << reg != 0)
   };
   // Windows 2.0.3 also spills through `x19`, set to `sp` in the prologue.
   let sp_copies = steps
      .iter()
      .take(NEAR * 2)
      .filter_map(|step| {
         match step.op {
            Op::Offset { reg, base: 31, .. } | Op::Move { dst: reg, src: 31 } => Some(reg),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let frame = |base: Reg| base == 31 || base == 29 || sp_copies.contains(&base);
   let spill = steps.iter().skip(from).take_while(live).find_map(|step| {
      match (store(step), step.op) {
         (Some((value, base, offset)), _) if value == reg && frame(base) => {
            Some((base, offset))
         },
         (
            _,
            Op::StorePair {
               values: [first, second],
               base: 31,
               offset,
               size: 8,
            },
         ) => {
            (first == reg)
               .then_some((31, offset))
               .or_else(|| (second == reg).then_some((31, offset + 8)))
         },
         _ => None,
      }
   });
   let copied = || {
      let mut held = 1u32 << reg;
      for step in steps.iter().skip(from).take(KEPT) {
         if let Native::Arm64(Insn::Tbz { rt, bit: 0, .. } | Insn::Cbz { rt, .. }) = step.native
            && held & 1 << rt != 0
         {
            return true;
         }
         let moved = match step.op {
            Op::Move { dst, src } if held & 1 << src != 0 => Some(dst),
            _ => None,
         };
         held &= !step.writes;
         if flow::calls(step) {
            held &= !Isa::Aarch64.caller_saved();
         }
         if let Some(dst) = moved {
            held |= 1 << dst;
         }
         if held == 0 {
            return false;
         }
      }
      false
   };
   within(from, reg)
      || spill.is_some_and(|spill| {
         steps.iter().enumerate().skip(from).any(|(at, step)| {
            matches!(load(step), Some((loaded, base, offset))
               if (base, offset) == spill && within(at + 1, loaded))
         })
      })
      || copied()
}

/// The call from `from` on whose return slot holds what is at the stack
/// address `slot` at `steps[at]`, directly or copied through a vector
/// register once, or on macOS through a general register.
fn returned_into(
   ix: &Index<'_>,
   code: &Code,
   from: usize,
   at: usize,
   slot: isize,
   copied: bool,
) -> Option<usize> {
   let sret = ix.isa.slot()?;
   for index in (from..at).rev() {
      let step = &code.steps[index];
      if flow::calls(step) && code.stack(index, sret, 0) == Some(slot) {
         return Some(index);
      }
      if let Some((false, vreg, base, offset)) = vector(ix, step)
         && code.stack(index, base, offset) == Some(slot)
      {
         if copied {
            return None;
         }
         let (load, source) = (from..index).rev().find_map(|earlier| {
            match vector(ix, &code.steps[earlier])? {
               (true, loaded, base, offset) if loaded == vreg => {
                  Some((earlier, code.stack(earlier, base, offset)?))
               },
               _ => None,
            }
         })?;
         return returned_into(ix, code, from, load, source, true);
      }
      if let Op::Store {
         value,
         base,
         offset,
         ..
      } = step.op
         && code.stack(index, base, offset) == Some(slot)
      {
         let Value::Reg(held) = value else {
            return None;
         };
         if copied || store(step).is_none() {
            return None;
         }
         let (copy, source) = (from..index).rev().find_map(|earlier| {
            match load(&code.steps[earlier])? {
               (loaded, base, offset) if loaded == held => {
                  Some((earlier, code.stack(earlier, base, offset)?))
               },
               _ => None,
            }
         })?;
         return returned_into(ix, code, from, copy, source, true);
      }
   }
   None
}

/// A 16-byte vector load or store, `movaps`/`movups` or `ldr`/`str`/`ldp`/`stp`
/// of `q` registers: whether it loads, the vector register, base and offset.
fn vector(ix: &Index<'_>, step: &Step) -> Option<(bool, usize, Reg, isize)> {
   match step.native {
      Native::Arm64(Insn::Other(word)) => {
         let (load, offset) = match word & 0xFFC0_0000 {
            0x3D80_0000 => (false, ((word >> 10) & 0xFFF).cast_signed() as isize * 16),
            0x3DC0_0000 => (true, ((word >> 10) & 0xFFF).cast_signed() as isize * 16),
            0xAD00_0000 | 0xAD40_0000 => {
               let imm = (((word >> 15) & 0x7F) << 25).cast_signed() >> 25;
               (word & 0x40_0000 != 0, imm as isize * 16)
            },
            _ => return None,
         };
         Some((
            load,
            (word & 31) as usize,
            ((word >> 5) & 31) as Reg,
            offset,
         ))
      },
      Native::X86(Mnemonic::Movaps | Mnemonic::Movups) => {
         let insn = decode(ix, step)?;
         let load = insn.op0_kind() == OpKind::Register;
         let (xmm, mem) = if load {
            (insn.op0_register(), 1)
         } else {
            (insn.op1_register(), 0)
         };
         let base = insn.memory_base();
         if insn.op_kind(mem) != OpKind::Memory
            || insn.memory_index() != Register::None
            || !base.is_gpr64()
         {
            return None;
         }
         let offset = isize::try_from(insn.memory_displacement64().cast_signed()).ok()?;
         Some((
            load,
            xmm.number(),
            Reg::try_from(base.number()).ok()?,
            offset,
         ))
      },
      _ => None,
   }
}

/// The one function loading any of `anchors`, an arm64 outlined stub's
/// callers in its place.
fn one_loader<'ix>(ix: &'ix Index<'_>, anchors: &[usize], what: &str) -> Found<Func<'ix>> {
   let funcs = loaders(ix, anchors);
   match funcs[..] {
      [func] => Ok(func),
      _ => Err(format!("{what} matched {} times", funcs.len())),
   }
}

/// The functions loading any of `anchors`, an arm64 outlined stub's callers in
/// its place.
fn loaders<'ix>(ix: &'ix Index<'_>, anchors: &[usize]) -> Vec<Func<'ix>> {
   let mut funcs = anchors
      .iter()
      .flat_map(|&anchor| {
         ix.flat_loaders(anchor..anchor + 1)
            .iter()
            .copied()
            .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
   funcs.sort_unstable_by_key(|func| func.start);
   funcs.dedup_by_key(|func| func.start);
   funcs
}

/// Whether x86 functions `first` and `second` run the same instructions up
/// to their first `ret`. ELF builds keep a copy of `Div::child` per crate.
pub(crate) fn same_code(ix: &Index<'_>, first: usize, second: usize) -> bool {
   let body = |start: usize| {
      let func = ix.func(start).ok()?;
      let steps = func.head(0x100);
      let end = steps.iter().position(|step| step.op == Op::Ret)?;
      let local = func.start..func.end;
      let shape = |step: &Step| {
         match step.op {
            Op::Branch(target) | Op::Jump(target) if local.contains(&target) => {
               (Op::Branch(target - func.start), None)
            },
            Op::Other => (Op::Other, decode(ix, step)),
            op => (op, None),
         }
      };
      Some(steps[..end].iter().map(shape).collect::<Vec<_>>())
   };
   matches!(ix.isa, Isa::X86_64 { .. })
      && body(first).is_some_and(|steps| Some(steps) == body(second))
}

fn decode(ix: &Index<'_>, step: &Step) -> Option<Instruction> {
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
   (!insn.is_invalid()).then_some(insn)
}

/// Whether `Image::hook_call` can redirect the x86 call `step`.
pub(crate) fn hookable(ix: &Index<'_>, step: &Step) -> bool {
   match ix.image.read(step.at, 2) {
      Some([0xE8, _]) => step.len == 5,
      Some([0xFF, 0x15]) => step.len == 6,
      _ => false,
   }
}

/// The register x86 frame slots are addressed from, `rbp` on Win64.
const fn x86_frame(win64: bool) -> (Reg, Frame) {
   if win64 {
      (5, Frame::Reg(Register::RBP))
   } else {
      (4, Frame::Stack)
   }
}

const fn loaded(step: &Step) -> Option<usize> {
   match step.op {
      Op::Addr { target, .. } | Op::Global { target, .. } => Some(target),
      _ => None,
   }
}

const fn callee(step: &Step) -> Option<usize> {
   match step.op {
      Op::Call(target) => Some(target),
      _ => None,
   }
}

/// `(reg, base, offset)` of an 8-byte load.
const fn load(step: &Step) -> Option<(Reg, Reg, isize)> {
   match step.op {
      Op::Load {
         reg,
         base,
         offset,
         size: 8,
      } => Some((reg, base, offset)),
      _ => None,
   }
}

/// `(value, base, offset)` of an 8-byte register store.
const fn store(step: &Step) -> Option<(Reg, Reg, isize)> {
   match step.op {
      Op::Store {
         value: Value::Reg(value),
         base,
         offset,
         size: 8,
      } => Some((value, base, offset)),
      _ => None,
   }
}
