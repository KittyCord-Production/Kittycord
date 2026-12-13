//! The message hover bar's quick reactions, which the `quick-reactions-<n>`
//! tweak raises past Phoenix's three, and the reaction futures the
//! `super-reactions` tweak sends as super reactions.

use std::collections::HashMap;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Val,
      },
   },
   locate::{
      arg_offset,
      seeded_steps,
   },
};

/// How many quick reactions Phoenix ships.
pub const SHIPPED: u8 = 3;
/// The steps the iterator's stores and the collect's call span.
const REACH: usize = 10;

/// The address of the four code bytes that hold the hover bar's quick
/// reaction count, an `imm32` on x86-64 and a `movz` on arm64.
///
/// libdiscord builds the reactions in a function the chat list calls:
/// frecent emojis, backfilled from three defaults when fewer than three are
/// left, then `take(3)` into the list. The take's 3 is written into the
/// iterator's `n` right before the collect, so changing it changes how many
/// emojis the next render keeps. Windows and macOS keep no
/// `composer_shortcodes.rs` location in that function, so it is found among
/// the chat list's callees.
pub fn quick_reaction_take(ix: &Index<'_>) -> Found<usize> {
   let takes = |mut callees: Vec<usize>| {
      callees.sort_unstable();
      callees.dedup();
      callees
         .into_iter()
         .filter_map(|callee| take_site(ix, &ix.func(callee).ok()?))
         .collect::<Vec<_>>()
   };
   let direct = takes(
      ix.source("chat/list.rs")
         .iter()
         .flat_map(Func::calls)
         .collect(),
   );
   if !direct.is_empty() {
      return crate::one("quick reaction take", &direct);
   }
   // Newer builds call the builder two calls down from the chat state.
   let deeper = takes(
      ix.source("chat/state.rs")
         .iter()
         .flat_map(Func::calls)
         .filter_map(|callee| ix.func(callee).ok())
         .flat_map(|func| func.calls())
         .collect(),
   );
   if !deeper.is_empty() {
      return crate::one("quick reaction take", &deeper);
   }
   // Windows since 2.0.3 reaches the chat state's call only through a
   // function table, and a `chat/modal.rs` function calls it directly.
   let modal = takes(
      ix.source("chat/modal.rs")
         .iter()
         .flat_map(Func::calls)
         .collect(),
   );
   crate::one("quick reaction take", &modal)
}

/// The count the take's code bytes hold.
#[must_use]
pub fn count(isa: Isa, code: [u8; 4]) -> Option<u8> {
   if isa != Isa::Aarch64 {
      return (code[1..] == [0, 0, 0]).then_some(code[0]);
   }
   let word = u32::from_le_bytes(code);
   // `movz` with no shift, either register width.
   if word & 0x7FE0_0000 != 0x5280_0000 {
      return None;
   }
   u8::try_from((word >> 5) & 0xFFFF).ok()
}

/// `code` with its count replaced by `count`.
#[must_use]
pub fn with_count(isa: Isa, code: [u8; 4], count: u8) -> [u8; 4] {
   if isa != Isa::Aarch64 {
      return u32::from(count).to_le_bytes();
   }
   let word = u32::from_le_bytes(code) & !(0xFFFF << 5);
   (word | u32::from(count) << 5).to_le_bytes()
}

/// The count's address in `func`'s only `take(3)`, when it also tests the
/// frecent count against 3 before the backfill.
fn take_site(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   let steps = func.steps();
   let tests = steps
      .windows(2)
      .filter(|pair| {
         matches!(pair[0].op, Op::Cmp { value, .. } if value == u64::from(SHIPPED))
            && matches!(pair[1].op, Op::Branch(_))
      })
      .count();
   if tests != 1 {
      return None;
   }
   let takes = (0..steps.len())
      .filter_map(|at| {
         let near = &steps[at.saturating_sub(REACH)..(at + REACH).min(steps.len())];
         take_store(ix.isa, near, at.min(REACH))
      })
      .collect::<Vec<_>>();
   let [take] = takes[..] else {
      return None;
   };
   let code = ix.image.read(take, 4)?.try_into().ok()?;
   (count(ix.isa, code) == Some(SHIPPED)).then_some(take)
}

/// The count's address when `steps[at]` writes `take(3)`'s `n`: an 8-byte
/// store of 3, directly or through a register, into the iterator the collect
/// right after takes. The stores just before lay the iterator out from its
/// start, with `n` as its last field.
fn take_store(isa: Isa, steps: &[Step], at: usize) -> Option<usize> {
   let three = u64::from(SHIPPED);
   let (store, code) = match steps[at].op {
      Op::Store {
         value: Value::Imm(value),
         ..
      } if value == three => {
         // `REX.W C7 /0 disp8 imm32`, the immediate in the last four bytes.
         (
            at,
            steps[at].at + usize::from(steps[at].len).checked_sub(4)?,
         )
      },
      Op::Imm { reg, value } if value == three => {
         let stored = steps[at + 1..].iter().position(|step| {
            match step.op {
               Op::Store {
                  value: Value::Reg(from),
                  ..
               } => from == reg,
               Op::StorePair { values, .. } => values[1] == reg,
               _ => false,
            }
         })?;
         if steps[at + 1..at + 1 + stored]
            .iter()
            .any(|step| step.writes & (1 << reg) != 0)
         {
            return None;
         }
         (at + 1 + stored, steps[at].at)
      },
      _ => return None,
   };
   // PE arm64 pairs the count with the iterator field before it, `stp x8,
   // x11`.
   let (base, field) = match steps[store].op {
      Op::Store {
         base,
         offset,
         size: 8,
         ..
      } => (base, offset),
      Op::StorePair {
         base,
         offset,
         size: 8,
         ..
      } => (base, offset + 8),
      _ => return None,
   };
   let call = store
      + steps[store..]
         .iter()
         .position(|step| matches!(step.op, Op::Call(_)))?;
   if steps[store + 1..call]
      .iter()
      .any(|step| step.writes & (1 << base) != 0)
   {
      return None;
   }
   // x86-64 stores through the argument register. arm64 points the argument
   // at the iterator, before or after the stores.
   let arg = isa.slot_arg(0)?;
   let start = if base == arg {
      0
   } else {
      let last = steps[..call]
         .iter()
         .rev()
         .find(|step| step.writes & (1 << arg) != 0)?;
      match last.op {
         Op::Offset {
            reg,
            base: from,
            offset,
         } if reg == arg && from == base => offset,
         _ => return None,
      }
   };
   if field <= start {
      return None;
   }
   // PE arm64 lays the iterator out between loading the count and storing
   // it, next to unrelated drop flags.
   let mut laid_out = steps[at..store].iter().any(|step| {
      matches!(step.op, Op::Store { base: to, offset, .. } | Op::StorePair { base: to, offset, .. }
         if to == base && offset == start)
   });
   for step in steps[..at].iter().rev() {
      let offset = match step.op {
         Op::Store {
            base: to, offset, ..
         }
         | Op::StorePair {
            base: to, offset, ..
         } if to == base => offset,
         _ => break,
      };
      if offset < start || offset >= field {
         return None;
      }
      laid_out |= offset == start;
   }
   laid_out.then_some(code)
}

/// The error a reaction future returns for a super reaction without Nitro.
const NEEDS_NITRO: &[u8] = b"super reactions need Nitro";
/// Steps a poll takes to read its state.
const STATE_REACH: usize = 32;

/// A poll of libdiscord's reaction future, which applies a reaction locally,
/// queues it, and sends it.
///
/// Its upvars hold the burst flag with the add flag right after, which every
/// step reads, so setting the burst flag while the future has not started
/// makes the whole future treat the reaction as a super reaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReactionPoll {
   pub poll:  usize,
   /// The future's state byte, 0 before its first poll.
   pub state: isize,
   /// The upvar burst flag, with the add flag at the next byte.
   pub burst: isize,
}

/// Every reaction future poll whose upvars [`ReactionPoll`] reads.
///
/// They are the functions loading [`NEEDS_NITRO`] that read the two bytes
/// right after their state byte and never write them, where rustc lays out
/// the flag upvars (builds 2498 to 101209 on every platform). Copies inlined
/// into larger futures keep the flags elsewhere or write them, so they do not
/// qualify.
pub fn reaction_polls(ix: &Index<'_>) -> Found<Vec<ReactionPoll>> {
   let mut loaders = ix.literal(NEEDS_NITRO).iter().copied().collect::<Vec<_>>();
   if loaders.is_empty() {
      loaders = builders(ix, NEEDS_NITRO);
   }
   let mut polls = loaders
      .iter()
      .filter_map(|func| reaction_poll(ix, func))
      .collect::<Vec<_>>();
   polls.sort_unstable_by_key(|poll| poll.poll);
   polls.dedup();
   if polls.is_empty() {
      return Err("no reaction future reads its burst flag".into());
   }
   Ok(polls)
}

/// The functions writing `text` out of 8-byte immediates, which macOS x86-64
/// 2.0.101557 does in place of keeping the literal: code holding its first 8
/// bytes whose function stores every 8-byte piece at its offset from one base.
fn builders<'ix>(ix: &'ix Index<'ix>, text: &[u8]) -> Vec<Func<'ix>> {
   let Some(head) = text.get(..8) else {
      return Vec::new();
   };
   let mut found = ix
      .image
      .find_bytes(head)
      .into_iter()
      .filter_map(|at| ix.function(at))
      .filter(|func| {
         let mut stored = Vec::new();
         flow::walk(ix.isa, &func.steps(), |_, step, regs| {
            if let Op::Store {
               value,
               base,
               offset,
               size: size @ (2 | 4 | 8),
            } = step.op
               && let Some(imm) = flow::imm_of(value, regs)
            {
               stored.push((base, offset, imm.to_le_bytes(), usize::from(size)));
            }
         });
         stored.iter().any(|&(base, start, ..)| {
            text.chunks(8).enumerate().all(|(index, piece)| {
               let offset = start + isize::try_from(index * 8).unwrap_or(isize::MAX);
               stored.iter().any(|&(to, at, bytes, size)| {
                  to == base && at == offset && size == piece.len() && bytes[..size] == *piece
               })
            })
         })
      })
      .collect::<Vec<_>>();
   found.sort_unstable_by_key(|func| func.start);
   found.dedup_by_key(|func| func.start);
   found
}

fn reaction_poll(ix: &Index<'_>, func: &Func<'_>) -> Option<ReactionPoll> {
   let ops = through_future(ix, func.flat_steps(), ix.isa.slot_arg(0)?);
   let state = state_byte(&ops)?;
   let burst = state + 1;
   let reads = |at: isize| {
      ops.iter().any(|op| {
         match *op {
            Op::Load {
               base: FUTURE,
               offset,
               size: size @ (1 | 2),
               ..
            } => (offset..offset + isize::from(size)).contains(&at),
            Op::CmpMem {
               base: FUTURE,
               offset,
               size: 1,
               ..
            }
            | Op::TestMem {
               base: FUTURE,
               offset,
               size: 1,
               ..
            } => offset == at,
            _ => false,
         }
      })
   };
   (reads(burst) && reads(burst + 1) && !writes(&ops, burst..burst + 2)).then_some(
      ReactionPoll {
         poll: func.start,
         state,
         burst,
      },
   )
}

/// The offset of the state byte a poll reads through its future before any
/// call or branch.
fn state_byte(ops: &[Op]) -> Option<isize> {
   for op in ops.iter().take(STATE_REACH) {
      match *op {
         Op::Load {
            base: FUTURE,
            offset,
            size: 1,
            ..
         } => return Some(offset),
         Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Ret => return None,
         _ => {},
      }
   }
   None
}

/// A base no register has, standing for the future a poll takes.
const FUTURE: Reg = 0xFF;

/// The ops of `steps` seeded with the future arriving in `entry`, each
/// access through a register holding the future made through [`FUTURE`] at the
/// future's offset. Windows spills the future and reloads it into another
/// register before the flags' reads.
fn through_future(ix: &Index<'_>, steps: Vec<Step>, entry: Reg) -> Vec<Op> {
   let steps = seeded_steps(ix, steps, &[(entry, 0)]);
   let mut spills = HashMap::<isize, isize>::new();
   let mut ops = Vec::with_capacity(steps.len());
   flow::walk(ix.isa, &steps, |_, step, regs| {
      let future = |reg: Reg| {
         match regs.get(usize::from(reg)).copied()? {
            Val::Spilled { slot, bias } => spills.get(&slot).map(|by| by + bias),
            value => arg_offset(value),
         }
      };
      let frame = |base: Reg, offset: isize| {
         match regs.get(usize::from(base)).copied()? {
            value @ Val::Stack(at) if arg_offset(value).is_none() => Some(at + offset),
            _ => None,
         }
      };
      let base = match step.op {
         Op::Offset { base, .. }
         | Op::Load { base, .. }
         | Op::LoadIndexed { base, .. }
         | Op::Store { base, .. }
         | Op::LoadPair { base, .. }
         | Op::StorePair { base, .. }
         | Op::CmpMem { base, .. }
         | Op::TestMem { base, .. }
         | Op::Atomic { base, .. } => Some(base),
         _ => None,
      };
      let spilled = match step.op {
         Op::Store {
            value,
            base,
            offset,
            size,
         } => {
            let held = match value {
               Value::Reg(value) if size == 8 => future(value),
               _ => None,
            };
            frame(base, offset).map(|slot| vec![(slot, held)])
         },
         Op::StorePair {
            values,
            base,
            offset,
            size,
         } => {
            frame(base, offset).map(|slot| {
               let width = isize::from(size);
               let held = |value| if size == 8 { future(value) } else { None };
               vec![(slot, held(values[0])), (slot + width, held(values[1]))]
            })
         },
         _ => None,
      };
      ops.push(match base.and_then(|base| Some((base, future(base)?))) {
         Some((base, by)) => step.op.rebased(base, FUTURE, by),
         None => step.op,
      });
      for (slot, held) in spilled.into_iter().flatten() {
         match held {
            Some(by) => spills.insert(slot, by),
            None => spills.remove(&slot),
         };
      }
   });
   ops
}

/// Whether any op stores into `bytes` of the future.
fn writes(ops: &[Op], bytes: std::ops::Range<isize>) -> bool {
   ops.iter().any(|op| {
      let (offset, size) = match *op {
         Op::Store {
            base: FUTURE,
            offset,
            size,
            ..
         } => (offset, isize::from(size)),
         Op::StorePair {
            base: FUTURE,
            offset,
            size,
            ..
         } => (offset, 2 * isize::from(size)),
         _ => return false,
      };
      offset < bytes.end && bytes.start < offset + size
   })
}

/// The chat pane's source, whose reaction entry starts Discord's own super
/// reaction path.
const PANE_REACTIONS: &str = "chat/pane_reactions.rs";
/// The source of the burst color fetch a super reaction awaits.
const BURST_COLORS: &str = "burst_colors.rs";
/// The entry's arguments: the pane, channel, message, emoji, burst flag,
/// location, add-only flag and window context.
const ENTRY_ARGS: usize = 8;
/// The has-reacted check is a lock and one store query.
const CHECK_MOST: usize = 0x100;

/// Where the chat pane turns a reaction click into Discord's own super
/// reaction path, and how a toggle there asks whether it removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BurstEntry {
   /// `fn(pane, channel, message, &emoji, burst, location, add_only, cx)`.
   /// With `burst` set it fetches the emoji's burst colors before reacting,
   /// so the local reaction draws with them. With `add_only` clear the pane
   /// task toggles: it removes when [`Self::has_reacted`] says so.
   pub entry:       usize,
   /// `fn(client, &(&channel, &message, &emoji, &burst), caller) -> bool`, whether
   /// the user has the reaction of that kind. The pane task asks it right
   /// before it polls the reaction future once, on the same thread.
   pub has_reacted: usize,
}

/// The [`BurstEntry`] of the chat pane whose reaction futures are `polls`.
///
/// The entry is the pane reactions function calling the burst color fetch
/// and taking [`ENTRY_ARGS`]. The check is the only small callee of a pane
/// task polling a reaction future that reads its burst flag through the
/// fourth pointer of its second argument and calls what a callee of the
/// reaction future calls, the store query its already-reacted check shares.
pub fn burst_entry(ix: &Index<'_>, polls: &[ReactionPoll]) -> Found<BurstEntry> {
   let colors = ix.source(BURST_COLORS);
   let pane = ix.source(PANE_REACTIONS);
   let mut entries = pane
      .iter()
      .filter(|func| {
         func
            .calls()
            .iter()
            .any(|&callee| colors.iter().any(|fetch| fetch.start == callee))
      })
      .filter(|func| {
         crate::locate::stack_arity(ix, func).map_or_else(
            || ix.isa.arg(ENTRY_ARGS - 1).is_some(),
            |args| args == ENTRY_ARGS,
         )
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   entries.sort_unstable();
   entries.dedup();
   let entry = crate::one("pane reaction entry", &entries)?;

   let mut queries = Vec::new();
   let mut checks = Vec::new();
   for poll in polls {
      let poll = ix.func(poll.poll)?;
      for check in poll.calls() {
         if let Ok(func) = ix.func(check) {
            queries.extend(func.calls());
         }
      }
      let tasks = poll
         .callers()
         .filter(|task| pane.iter().any(|func| func.start == task.start));
      for task in tasks.iter() {
         checks.extend(task.calls().into_iter().filter(|&callee| {
            callee != poll.start
               && ix.func(callee).is_ok_and(|func| {
                  func.end - func.start <= CHECK_MOST
                     && reads_burst_arg(ix, &func.steps())
                     && func.calls().iter().any(|query| queries.contains(query))
               })
         }));
      }
   }
   checks.sort_unstable();
   checks.dedup();
   let has_reacted = crate::one("has-reacted check", &checks)?;
   Ok(BurstEntry { entry, has_reacted })
}

/// Whether `steps` load the channel and message pointers from the first two
/// words of their second argument and the burst byte through its fourth.
fn reads_burst_arg(ix: &Index<'_>, steps: &[Step]) -> bool {
   let Some(args) = ix.isa.arg(1) else {
      return false;
   };
   let word_at = |at: isize| {
      steps.iter().find_map(|step| {
         match step.op {
            Op::Load {
               reg,
               base,
               offset,
               size: 8,
            } if base == args && offset == at => Some(reg),
            Op::LoadPair {
               regs,
               base,
               offset,
               size: 8,
            } if base == args && (offset == at || offset + 8 == at) => {
               Some(regs[usize::from(offset != at)])
            },
            _ => None,
         }
      })
   };
   let (Some(_), Some(_), Some(burst)) = (word_at(0), word_at(8), word_at(0x18)) else {
      return false;
   };
   steps
      .iter()
      .any(|step| matches!(step.op, Op::Load { base, offset: 0, size: 1, .. } if base == burst))
}
