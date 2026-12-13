//! What draws and computes Phoenix's pending friend and message request counts.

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
      entry_hookable,
      regs_of,
      stack_arity,
   },
   one,
};

/// The id the DM list gives its pending friend requests badge.
pub const FRIENDS_BADGE: &[u8] = b"dm-friends-badge";
/// The id the DM list gives its message requests badge.
pub const MESSAGE_REQUESTS_BADGE: &[u8] = b"dm-message-requests-badge";
/// The Friends page's Pending tab label.
const PENDING_TAB: &[u8] = b"FRIENDS_SECTION_PENDING";
/// The DM list's Friends row link, which 2.0.101321 has in place of
/// [`FRIENDS_BADGE`].
const FRIENDS_LINK: &[u8] = b"dm-friends-link";
const MESSAGE_REQUESTS_LINK: &[u8] = b"dm-message-requests-link";
/// The rows' labels, which each row's own builder loads since 2.0.101321.
const FRIENDS_LABEL: &[u8] = b"Friends";
const MESSAGE_REQUESTS_LABEL: &[u8] = b"Message Requests";
/// How far past the load of its id the call drawing a badge is.
const BADGE_REACH: usize = 0x40;

/// What draws the DM list's pending counts.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PendingCounts {
   pub badges:           Badges,
   /// `u32 f(&RelationshipStore)`, the incoming friend and game friend
   /// requests the DM list's Friends row and the inbox's Friends tab show.
   pub friend_requests:  usize,
   /// `u32 f(&Store)`, the message requests the DM list's Message Requests
   /// row and the Home button's count show.
   pub message_requests: usize,
}

/// What draws the DM list's row badges.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Badges {
   /// `fn(out, id: &str, count: u32, _, _) -> out`, which draws
   /// [`FRIENDS_BADGE`] and [`MESSAGE_REQUESTS_BADGE`] only. Linux builds give
   /// each id its own copy of it.
   ById(Vec<usize>),
   /// Each row's own `fn(out, count: u32, _) -> out`, since 2.0.101321.
   PerRow {
      friends:          usize,
      message_requests: usize,
   },
}

impl Badges {
   #[must_use]
   pub fn funcs(&self) -> Vec<usize> {
      match self {
         Self::ById(funcs) => funcs.clone(),
         Self::PerRow {
            friends,
            message_requests,
         } => vec![*friends, *message_requests],
      }
   }
}

/// The DM list draws both badges through one builder, each call just after the
/// load of its id.
///
/// The friends count comes from the call whose result the count argument was
/// copied from. Where the ids are gone, each row has a builder of its own that
/// loads the row's label.
pub fn pending_counts(ix: &Index<'_>) -> Found<PendingCounts> {
   let (badges, friend_requests, message_requests) = if ix.text(FRIENDS_BADGE).is_empty() {
      let (friends, friend_requests) = row_badge(ix, FRIENDS_LINK, FRIENDS_LABEL)?;
      let (requests, message_requests) =
         row_badge(ix, MESSAGE_REQUESTS_LINK, MESSAGE_REQUESTS_LABEL)?;
      let badges = Badges::PerRow {
         friends,
         message_requests: requests,
      };
      (badges, friend_requests, message_requests)
   } else {
      let (list, friends_call, badge) = badge_call(ix, FRIENDS_BADGE)?;
      let (requests_list, requests_call, requests_badge) =
         badge_call(ix, MESSAGE_REQUESTS_BADGE)?;
      let badges = if badge == requests_badge {
         vec![badge]
      } else if same_shape(ix, badge, requests_badge) || same_arity(ix, badge, requests_badge) {
         vec![badge, requests_badge]
      } else {
         return Err(format!(
            "the DM badges are drawn by {badge:#x} and {requests_badge:#x}"
         ));
      };
      (
         Badges::ById(badges),
         count_source(ix, &list, friends_call, 2)?,
         count_source(ix, &requests_list, requests_call, 2)?,
      )
   };
   let counter = ix.func(friend_requests)?;
   if !counts_incoming(&counter) && called_tallies(ix, &counter).is_empty() {
      return Err(format!(
         "friend requests count at {friend_requests:#x} compares no type with 3"
      ));
   }
   Ok(PendingCounts {
      badges,
      friend_requests,
      message_requests,
   })
}

/// How a Home count or badge gets the friend requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FriendRequests {
   /// Counted in its own code, so a hook on the friend requests count misses it.
   Inlined,
   /// Through [`PendingCounts::friend_requests`], whose hook already applies.
   Called,
   /// From the relationship tallies [`PendingCounts::friend_requests`] also
   /// adds up. Their hook moves only the incoming requests, so the count's
   /// original still answers what it leaves, the game friend requests.
   Tallied,
}

/// A Home count or badge and how it gets the friend requests.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Home {
   pub func:            usize,
   pub friend_requests: FriendRequests,
}

/// `u32 f(&RelationshipStore)`, the number on the Home button.
///
/// It adds other counts to the friend requests `friend_requests` counts,
/// inlined but for its one call, which counts the game friend requests. The
/// Home button is the other caller of that which counts incoming requests and
/// returns a plain count. Newer builds call `friend_requests` itself instead,
/// and Windows calls the tallies `friend_requests` adds up and the message
/// requests count.
pub fn home_count(ix: &Index<'_>, found: &PendingCounts) -> Found<Home> {
   // Build 2383 adds a memoized `(out, cell, &Store, _)` caller, later builds
   // an `(out, &Store)` one.
   let plain = |func: &Func<'_>| {
      !returns_badge(ix, func) && !reads_arg(ix, func, 1) && !reads_arg(ix, func, 2)
   };
   home(
      ix,
      found.friend_requests,
      "Home count",
      |func| counts_incoming(func) && plain(func),
      plain,
      |func| plain(func) && func.calls().contains(&found.message_requests),
   )
}

/// The one Home count or badge among the callers of the game friend requests
/// count that `inlined` accepts, or else among the callers of
/// `friend_requests` that `called` accepts. Where `friend_requests` adds up
/// relationship tallies, it is the one caller of everything `friend_requests`
/// calls that `tallied` accepts.
fn home(
   ix: &Index<'_>,
   friend_requests: usize,
   what: &str,
   inlined: impl Fn(&Func<'_>) -> bool,
   called: impl Fn(&Func<'_>) -> bool,
   tallied: impl Fn(&Func<'_>) -> bool,
) -> Found<Home> {
   let home = |func: Func<'_>, how| {
      Home {
         func:            func.start,
         friend_requests: how,
      }
   };
   let counter = ix.func(friend_requests)?;
   if let Some(first) = called_tallies(ix, &counter).first() {
      let sources = counter.calls();
      return first
         .callers()
         .filter(|func| {
            let calls = calls_or_loads(ix, func);
            func.start != friend_requests
               && sources.iter().all(|source| calls.contains(source))
               && tallied(func)
         })
         .one(what)
         .map(|func| home(func, FriendRequests::Tallied));
   }
   game_requests(ix, friend_requests)
      .and_then(|game| {
         game
            .callers()
            .filter(|func| func.start != friend_requests && inlined(func))
            .one(what)
      })
      .map(|func| home(func, FriendRequests::Inlined))
      .or_else(|err| {
         ix.func(friend_requests)?
            .callers()
            .filter(|func| {
               store_calls(ix, func).is_ok_and(|calls| calls.contains(&friend_requests))
                  && called(func)
            })
            .one(what)
            .map(|func| home(func, FriendRequests::Called))
            .map_err(|_| err)
      })
}

/// What `func` calls, and the code its loads of a pointer slot reach, since
/// Linux 2.0.101557's Home count loads one callee into a register for a loop.
fn calls_or_loads(ix: &Index<'_>, func: &Func<'_>) -> Vec<usize> {
   let mut calls = func.calls();
   calls.extend(func.steps().iter().filter_map(|step| {
      match step.op {
         Op::Global {
            target,
            store: false,
         } => ix.image.read_usize(target),
         _ => None,
      }
   }));
   calls
}

/// What `func` calls while its first argument register still holds the store
/// it was passed.
fn store_calls(ix: &Index<'_>, func: &Func<'_>) -> Found<Vec<usize>> {
   let store = ix.isa.arg(0).ok_or("no first argument register")?;
   let mut calls = Vec::new();
   flow::follow(ix.isa, &func.steps(), store, |step, holds| {
      if let Op::Call(target) = step.op
         && holds(store)
      {
         calls.push(target);
      }
   });
   Ok(calls)
}

/// Whether `func` reads argument register `index` before writing it.
fn reads_arg(ix: &Index<'_>, func: &Func<'_>, index: usize) -> bool {
   let Some(arg) = ix.isa.arg(index) else {
      return false;
   };
   for step in func.steps() {
      let reads = match step.op {
         Op::Move { src, .. } => src == arg,
         Op::Load { base, .. } | Op::Offset { base, .. } => base == arg,
         Op::Store { value, base, .. } => base == arg || value == Value::Reg(arg),
         _ => false,
      };
      if reads {
         return true;
      }
      if step.writes & 1 << arg != 0 || matches!(step.op, Op::Call(_)) {
         return false;
      }
   }
   false
}

/// `(state, count) f(&Store, _)`, a badge built from the friend requests count
/// and returned in the first two return registers.
///
/// State 2 is a count, state 1 an unread dot. The badge is the caller of the
/// game friend requests count which returns a count beside its state. It shares
/// [`home_count`]'s friend requests but not its message requests.
pub fn home_badge(ix: &Index<'_>, found: &PendingCounts) -> Found<Home> {
   home(
      ix,
      found.friend_requests,
      "Home badge",
      |func| returns_badge(ix, func),
      |func| returns_badge(ix, func) && !reads_arg(ix, func, 2),
      |func| returns_badge(ix, func),
   )
}

/// The tally words the Friends page reads, `out[0..=4]`.
const TAB_WORDS: u8 = 0b1_1111;

/// How many tallies a build keeps. macOS keeps a second one with the first's
/// loop, which x86 builds inline into the Friends page.
pub const TALLIES: usize = 2;

/// Each `fn(out: &mut [u64; N], &RelationshipStore) -> out` that tallies the
/// relationships by type, with `N` 8 until build 2498 and 5 since.
///
/// The Friends page badges its Pending tab with the incoming requests in
/// `out[1]`, and shows the tab while `out[1..=4]` adds up to more than 0. A
/// tally is what the page, which loads the tab's label, reaches in at most two
/// calls that compares a relationship type with 3 and 4 and fills its return
/// slot. Tallies the entry hook can't take are left out. Linux 2.0.101557's
/// page no longer reaches it within two calls, so the DM list's friend
/// requests count, which calls the same tally, is a second way in.
pub fn relationship_counts(ix: &Index<'_>) -> Found<Vec<usize>> {
   let near = ix
      .literal(PENDING_TAB)
      .iter()
      .flat_map(Func::calls)
      .chain(pending_counts(ix).ok().map(|found| found.friend_requests))
      .collect::<Vec<_>>();
   let reached = near
      .iter()
      .filter_map(|&callee| ix.func(callee).ok())
      .flat_map(|func| func.calls())
      .chain(near.iter().copied())
      .filter_map(|callee| ix.func(callee).ok())
      .collect::<Vec<_>>();
   let tallies_by = |sorts: fn(&Func<'_>) -> bool| {
      let mut sorting = reached
         .iter()
         .filter(|func| sorts(func))
         .map(|func| (func.start, filled_words(ix, func)))
         .collect::<Vec<_>>();
      sorting.sort_unstable();
      sorting.dedup();
      // arm64 builds keep a 5-word tally beside the 8-word one, so the 5
      // words the page reads only qualify where no 8-word tally is left.
      let widest = if sorting.iter().any(|&(_, words)| words == u8::MAX) {
         u8::MAX
      } else {
         TAB_WORDS
      };
      sorting
         .into_iter()
         .filter(|&(_, words)| words & widest == widest)
         .map(|(callee, _)| callee)
         .collect::<Vec<_>>()
   };
   let mut tallies = tallies_by(sorts_relationships);
   if tallies.is_empty() {
      tallies = tallies_by(switches_relationships);
   }
   if tallies.len() > TALLIES {
      return Err(format!(
         "relationship counts matched {} times",
         tallies.len()
      ));
   }
   let (hookable, refused) = tallies
      .into_iter()
      .partition::<Vec<_>, _>(|&tally| entry_hookable(ix, tally).is_ok());
   if hookable.is_empty() {
      return Err(format!(
         "no tally can be hooked, {refused:x?} set x16 and x17 as they open"
      ));
   }
   Ok(hookable)
}

/// The relationship tallies `counter` calls and adds the incoming words of,
/// which Windows does since 2.0.3.
fn called_tallies<'ix>(ix: &'ix Index<'ix>, counter: &Func<'_>) -> Vec<Func<'ix>> {
   let mut calls = counter.calls();
   calls.sort_unstable();
   calls.dedup();
   calls
      .into_iter()
      .filter_map(|callee| ix.func(callee).ok())
      .filter(|tally| {
         (sorts_relationships(tally) || switches_relationships(tally))
            && filled_words(ix, tally) & TAB_WORDS == TAB_WORDS
      })
      .collect()
}

/// Whether `func` compares one register with 3 and with 4, the last two
/// relationship types.
fn sorts_relationships(func: &Func<'_>) -> bool {
   let steps = func.steps();
   let compared = |value| {
      steps.iter().fold(0_u32, |regs, step| {
         match step.op {
            Op::Cmp { reg, value: with } if with == value => regs | 1 << reg,
            _ => regs,
         }
      })
   };
   compared(3) & compared(4) != 0
}

/// Whether `func` switches on relationship types 1 to 4 through a jump table,
/// indexed by the type less 1 after a bound check against 3, which Windows
/// compiles its tally to since 2.0.3. Linux 2.0.100825 loads the table's
/// address between the check and the load.
fn switches_relationships(func: &Func<'_>) -> bool {
   let steps = func.steps();
   steps.iter().enumerate().any(|(at, step)| {
      let Op::Cmp { reg, value: 3 } = step.op else {
         return false;
      };
      matches!(steps.get(at + 1).map(|step| step.op), Some(Op::Branch(_)))
         && steps
            .iter()
            .skip(at + 2)
            .take(2)
            .any(|step| matches!(step.op, Op::LoadIndexed { index, scale: 4, .. } if index == reg))
   })
}

/// The words of the counts `func` returns through a slot that it writes, as a
/// bit per word.
fn filled_words(ix: &Index<'_>, func: &Func<'_>) -> u8 {
   let Some(slot) = ix.isa.slot() else {
      return 0;
   };
   let mut words = 0_u8;
   let mut fill = |offset: isize| {
      if offset % 8 == 0
         && let Ok(word @ 0..8) = usize::try_from(offset / 8)
      {
         words |= 1 << word;
      }
   };
   flow::follow(ix.isa, &func.steps(), slot, |step, holds| {
      match step.op {
         Op::Store {
            base,
            offset,
            size: 8,
            ..
         } if holds(base) => fill(offset),
         Op::StorePair {
            base,
            offset,
            size: 8,
            ..
         } if holds(base) => {
            fill(offset);
            fill(offset + 8);
         },
         _ => {},
      }
   });
   words
}

/// The function loading the UI id `id`, and the site and callee of the call
/// that draws its badge, the first after the load.
fn badge_call<'ix>(ix: &'ix Index<'ix>, id: &[u8]) -> Found<(Func<'ix>, usize, usize)> {
   let name = String::from_utf8_lossy(id);
   // The ids are packed back to back without a NUL, so `literal` misses them.
   let loads = ix
      .text(id)
      .into_iter()
      .flat_map(|at| ix.loads_of(at..at + 1))
      .map(|(site, _)| site)
      .collect::<Vec<_>>();
   let load = one(&format!("{name} load"), &loads)?;
   let list = ix
      .function(load)
      .ok_or_else(|| format!("the {name} load at {load:#x} is in no function"))?;
   let (site, badge) = list
      .calls_at()
      .into_iter()
      .find(|&(site, _)| site > load)
      .filter(|&(site, _)| site - load <= BADGE_REACH)
      .ok_or_else(|| format!("no call follows the {name} load at {load:#x}"))?;
   Ok((list, site, badge))
}

/// The builder of the row whose link `link` is, the one call in the row's
/// function to something that loads `label`, and the count it is passed.
fn row_badge(ix: &Index<'_>, link: &[u8], label: &[u8]) -> Found<(usize, usize)> {
   let name = String::from_utf8_lossy(link);
   let loads_of = |text: &[u8]| {
      ix.text(text)
         .into_iter()
         .flat_map(|at| ix.loads_of(at..at + 1))
         .map(|(site, _)| site)
         .collect::<Vec<_>>()
   };
   let load = one(&format!("{name} load"), &loads_of(link))?;
   let list = ix
      .function(load)
      .ok_or_else(|| format!("the {name} load at {load:#x} is in no function"))?;
   let labelled = loads_of(label)
      .into_iter()
      .filter_map(|site| ix.function(site).map(|func| func.start))
      .collect::<Vec<_>>();
   let calls = list
      .calls_at()
      .into_iter()
      .filter(|&(_, target)| labelled.contains(&target))
      .collect::<Vec<_>>();
   let [(site, badge)] = calls[..] else {
      return Err(format!(
         "{name}'s row calls {} builders that load its label",
         calls.len()
      ));
   };
   Ok((badge, count_source(ix, &list, site, 0)?))
}

/// Follows the count argument of the call at `site` in `list` back through
/// register copies and stack spills to the call that returned it.
fn count_source(ix: &Index<'_>, list: &Func<'_>, site: usize, count: usize) -> Found<usize> {
   let mut reg = ix.isa.slot_arg(count).ok_or("no count argument register")?;
   let steps = list.steps();
   let regs = regs_of(ix, &steps);
   let frame = |index: usize, base: Reg, offset: isize| {
      match regs[index][usize::from(base)] {
         Val::Stack(at) => Some(at + offset),
         _ => None,
      }
   };
   // The frame slot the count was reloaded from, while looking for its store.
   let mut spilled = None;
   let before = steps.partition_point(|step| step.at < site);
   for (index, step) in steps[..before].iter().enumerate().rev() {
      if let Some(slot) = spilled {
         if let Op::Store {
            value,
            base,
            offset,
            ..
         } = step.op
            && frame(index, base, offset) == Some(slot)
         {
            let Value::Reg(value) = value else {
               return Err(format!("the count at {:#x} is a constant", step.at));
            };
            reg = value;
            spilled = None;
         }
         continue;
      }
      match step.op {
         Op::Move { dst, src } if dst == reg => reg = src,
         Op::Load {
            reg: dst,
            base,
            offset,
            ..
         } if dst == reg && frame(index, base, offset).is_some() => {
            spilled = frame(index, base, offset);
         },
         Op::Call(target) if reg == ix.isa.ret() => {
            if let Some(callee) = list.through_outlined(target) {
               return Ok(callee);
            }
         },
         Op::Call(_) if ix.isa.caller_saved() & 1 << reg != 0 => {
            return Err(format!("a call at {:#x} clobbers the count", step.at));
         },
         _ if step.writes & 1 << reg != 0 => {
            return Err(format!("the count at {:#x} is no call's result", step.at));
         },
         _ => {},
      }
   }
   Err(format!("the badge call at {site:#x} has no count source"))
}

/// The one call `friend_requests` passes its store to, which counts the game
/// friend requests. Newer builds also call a relationship predicate.
fn game_requests<'ix>(ix: &'ix Index<'ix>, friend_requests: usize) -> Found<Func<'ix>> {
   let mut calls = store_calls(ix, &ix.func(friend_requests)?)?;
   calls.dedup();
   let [game_requests] = calls[..] else {
      return Err(format!(
         "friend requests count at {friend_requests:#x} passes its store to {} calls, not 1",
         calls.len()
      ));
   };
   ix.func(game_requests)
}

/// Whether `func` compares a relationship type with 3, an incoming request.
fn counts_incoming(func: &Func<'_>) -> bool {
   func.steps().iter().any(|step| {
      matches!(
         step.op,
         Op::Cmp { value: 3, .. }
            | Op::CmpMem {
               value: 3,
               size: 1,
               ..
            }
      )
   })
}

/// Whether `func` can answer state 2, directly or through a register it moves
/// to the return register, and sets the second return register after its
/// last call or on the way to a return.
fn returns_badge(ix: &Index<'_>, func: &Func<'_>) -> bool {
   let second: Reg = match ix.isa {
      Isa::X86_64 { .. } => 2,
      Isa::Aarch64 => 1,
      Isa::Thumb2 => return false,
   };
   let ret = ix.isa.ret();
   let steps = func.steps();
   let tail = steps
      .iter()
      .rposition(|step| matches!(step.op, Op::Call(_)))
      .map_or(&steps[..], |last| &steps[last + 1..]);
   let returned = steps.iter().fold(1_u32 << ret, |regs, step| {
      match step.op {
         Op::Move { dst, src } if dst == ret => regs | 1 << src,
         _ => regs,
      }
   });
   let state = steps
      .iter()
      .any(|step| matches!(step.op, Op::Imm { reg, value: 2 } if returned & 1 << reg != 0));
   let sets_second = |run: &[Step]| run.iter().any(|step| step.writes & 1 << second != 0);
   let before_ret = steps.iter().enumerate().any(|(at, step)| {
      step.op == Op::Ret && {
         let start = steps[..at]
            .iter()
            .rposition(|step| matches!(step.op, Op::Call(_) | Op::Branch(_) | Op::Jump(_)))
            .map_or(0, |last| last + 1);
         sets_second(&steps[start..at])
      }
   });
   state && (sets_second(tail) || before_ret)
}

/// Whether two copies of the badge builder read the same stack arguments:
/// build 2383 compiles one per id with different code.
fn same_arity(ix: &Index<'_>, first: usize, second: usize) -> bool {
   let arity = |func: usize| ix.func(func).ok().and_then(|func| stack_arity(ix, &func));
   let first = arity(first);
   first.is_some() && first == arity(second)
}

/// Whether `first` and `second` run the same instructions, whatever they
/// branch to or call, but for a few in 32. Each copy of a generic calls its
/// own copies of others, and macOS outlines different runs of each.
fn same_shape(ix: &Index<'_>, first: usize, second: usize) -> bool {
   let shape = |func: usize| {
      ix.func(func).map(|func| {
         func
            .flat_steps()
            .iter()
            .map(|step| {
               let op = match step.op {
                  Op::Call(_) => Op::Call(0),
                  Op::Jump(_) => Op::Jump(0),
                  Op::Branch(_) => Op::Branch(0),
                  Op::Addr { reg, .. } => Op::Addr { reg, target: 0 },
                  Op::Global { store, .. } => Op::Global { target: 0, store },
                  op => op,
               };
               (step.len, op)
            })
            .collect::<Vec<_>>()
      })
   };
   let (Ok(first), Ok(second)) = (shape(first), shape(second)) else {
      return false;
   };
   // Longest common subsequence, as outlining moves a few steps around.
   let mut row = vec![0_usize; second.len() + 1];
   for step in &first {
      let mut diagonal = 0;
      for (at, other) in second.iter().enumerate() {
         let above = row[at + 1];
         row[at + 1] = if step == other {
            diagonal + 1
         } else {
            above.max(row[at])
         };
         diagonal = above;
      }
   }
   let common = row[second.len()];
   first.len().max(second.len()) <= common + common / 32
}
