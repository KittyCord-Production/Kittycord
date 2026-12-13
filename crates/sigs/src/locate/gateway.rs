//! `libdiscord_gateway`'s `SocketSink`, whose `start_send` takes every frame
//! the gateway sends, and the `WsMessage` streams split from the same socket.

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Native,
      Op,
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
   },
   one,
};

const ADOPT_ANCHOR: &[u8] = b"gateway connect adopted the early socket";
const START_SEND_PANIC: &[u8] = b"assertion failed: this.state.is_none()";
const DISPATCH_OBSERVER_PANIC: &[u8] = b"dispatch observer panicked";
const START_SEND_SLOT: usize = 32;
const POLL_NEXT_SLOT: usize = 24;
/// `RwLock<Vec<_>>` puts the `Vec`'s capacity, pointer and length after its
/// lock word.
const OBSERVERS_PTR: isize = 0x10;
const OBSERVERS_LEN: isize = 0x18;
const REGISTER_HEAD: usize = 24;
const VTABLE_REACH: usize = 16;
/// Each observer type registers through its own generic wrapper, 28 on 2498.
const MIN_OBSERVERS: usize = 10;
/// `DispatchObserver::on_dispatch`'s vtable slot, after `drop_in_place`,
/// size, align and the event filter.
pub const ON_DISPATCH_SLOT: usize = 0x20;

/// `WsMessage::Text(String)`'s tag in `libdiscord_gateway::transport`.
pub const WS_MESSAGE_TEXT_TAG: u64 = 2;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GatewaySend {
   pub start_send_slots: Vec<usize>,
   pub start_send_fn:    usize,
   pub ok_tag:           u64,
}

/// A `dyn Stream` of `WsMessage`s the gateway reads, with every vtable slot
/// holding its `poll_next`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GatewayStream {
   pub poll_next: usize,
   pub slots:     Vec<usize>,
}

/// The read halves Discord splits from a gateway socket, one per connect path.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GatewayRecv {
   pub streams: Vec<GatewayStream>,
}

/// `libdiscord`'s `RwLock<Vec<Arc<dyn DispatchObserver>>>` registration,
/// taking the client, the observer's `ArcInner` and its vtable.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct DispatchObservers {
   pub register: usize,
   /// The list's lock word in the client, ahead of the `Vec`.
   pub lock:     isize,
}

/// Finds where `libdiscord` registers its dispatch observers.
///
/// The list is the one the fan-out after each gateway reducer reads. Linux
/// inlines that fan-out into the dispatcher, so the registration is the one
/// hook every OS has.
pub fn dispatch_observers(ix: &Index<'_>) -> Found<DispatchObservers> {
   // The batch-end and local-state-event panics go on with " at a " and
   // " on a ".
   let anchors = ix
      .text(DISPATCH_OBSERVER_PANIC)
      .into_iter()
      .filter(|&addr| {
         ix.image
            .read(addr + DISPATCH_OBSERVER_PANIC.len(), 1)
            .is_some_and(|next| next[0] != b' ')
      })
      .collect::<Vec<usize>>();
   let anchor = one("dispatch observer panicked anchor", &anchors)?;
   let fan_outs = ix.loaders(anchor..anchor + 1);
   let mut locks = fan_outs
      .iter()
      .flat_map(|func| list_locks(&func.steps()))
      .collect::<Vec<isize>>();
   if locks.is_empty() {
      // 101321 macOS x64's callers read other lists too, so a caller that calls the fan-out
      // gives only the locks it reads before that call.
      let starts = fan_outs.iter().map(|func| func.start).collect::<Vec<usize>>();
      let callers = fan_outs
         .iter()
         .flat_map(|func| func.callers().into_iter().collect::<Vec<_>>())
         .map(|caller| caller.steps())
         .collect::<Vec<_>>();
      locks = callers
         .iter()
         .filter_map(|steps| {
            let call = steps
               .iter()
               .rposition(|step| matches!(step.op, Op::Call(to) if starts.contains(&to)))?;
            Some(list_locks(&steps[..call]))
         })
         .flatten()
         .collect();
      if locks.is_empty() {
         locks = callers.iter().flat_map(|steps| list_locks(steps)).collect();
      }
   }
   locks.sort_unstable();
   locks.dedup();
   // Other lists sit beside the observers. The registration is the one
   // function pushing to one of them that each observer type's wrapper calls
   // with its own vtable.
   let touches = |step: &Step| {
      match step.op {
         Op::Offset { offset, .. } | Op::Load { offset, .. } => locks.binary_search(&offset).ok(),
         Op::Imm { value, .. } => {
            isize::try_from(value)
               .ok()
               .and_then(|value| locks.binary_search(&value).ok())
         },
         _ => None,
      }
   };
   let found = ix
      .heads(REGISTER_HEAD, |head| {
         head.iter().any(|step| touches(step).is_some())
      })
      .into_iter()
      .filter_map(|func| {
         let steps = func.steps();
         let lock = locks[steps.iter().find_map(touches)?];
         // A constructor filling a client on its stack stores there too.
         let pushes = steps.iter().any(|step| {
            matches!(step.op, Op::Store { base, offset, size: 8, .. }
               if offset == lock + OBSERVERS_LEN && base != ix.isa.sp())
         });
         (pushes && vtables_passed(ix, &func) >= MIN_OBSERVERS).then_some((func.start, lock))
      })
      .collect::<Vec<(usize, isize)>>();
   // macOS x64 takes its locks from the dispatcher, where a lock word at 8
   // belongs to a list that 119 generic functions push to. The observers'
   // list has one registration.
   let found = found
      .iter()
      .copied()
      .filter(|&(_, lock)| found.iter().filter(|other| other.1 == lock).count() == 1)
      .collect::<Vec<(usize, isize)>>();
   let (register, lock) = one("dispatch observer registration", &found)?;
   entry_hookable(ix, register)?;
   Ok(DispatchObservers { register, lock })
}

/// How many distinct addresses `func`'s callers load into its third argument
/// just before calling it.
fn vtables_passed(ix: &Index<'_>, func: &Func<'_>) -> usize {
   let Some(vtable_arg) = ix.isa.arg(2) else {
      return 0;
   };
   let mut vtables = func
      .flat_call_sites()
      .into_iter()
      .filter_map(|site| {
         let steps = ix.function(site)?.steps();
         let at = steps.iter().position(|step| step.at == site)?;
         steps[at.saturating_sub(VTABLE_REACH)..at]
            .iter()
            .rev()
            .find_map(|step| {
               match step.op {
                  Op::Addr { reg, target } if reg == vtable_arg => Some(target),
                  _ => None,
               }
            })
      })
      .collect::<Vec<usize>>();
   vtables.sort_unstable();
   vtables.dedup();
   vtables.len()
}

/// The lock word of each `RwLock<Vec<_>>` whose pointer and length `steps`
/// load back to back after touching the lock.
fn list_locks(steps: &[Step]) -> Vec<isize> {
   steps
      .windows(2)
      .enumerate()
      .filter_map(|(at, pair)| {
         let (
            Op::Load {
               reg,
               base,
               offset: ptr,
               size: 8,
            },
            Op::Load {
               base: len_base,
               offset: len,
               size: 8,
               ..
            },
         ) = (pair[0].op, pair[1].op)
         else {
            return None;
         };
         let lock = ptr - OBSERVERS_PTR;
         (reg != base && base == len_base && len == lock + OBSERVERS_LEN && lock > 0)
            .then_some(lock)
            .filter(|&lock| {
               steps[..at].iter().any(|step| {
                  matches!(step.op, Op::Offset { offset, .. } | Op::Load { offset, .. } if offset == lock)
               })
            })
      })
      .collect()
}

/// `SocketSink::start_send`, every vtable slot holding it, and its `Ok(())`.
pub fn send(ix: &Index<'_>) -> Found<GatewaySend> {
   let (vtable, start_send_fn, ok_tag) = sink(ix)?;
   let mut start_send_slots = ix
      .image
      .pointers_to(start_send_fn)
      .into_iter()
      .filter(|&slot| {
         slot
            .checked_sub(START_SEND_SLOT)
            .and_then(|table| start_send(ix, table))
            == Some(start_send_fn)
      })
      .collect::<Vec<_>>();
   start_send_slots.push(vtable + START_SEND_SLOT);
   start_send_slots.sort_unstable();
   start_send_slots.dedup();
   Ok(GatewaySend {
      start_send_slots,
      start_send_fn,
      ok_tag,
   })
}

/// Each function boxing the `SocketSink` loads its stream's vtable next,
/// after the sink's own (an arm64 `adrp` loads only a page).
pub fn recv(ix: &Index<'_>) -> Found<GatewayRecv> {
   let (sink, ..) = sink(ix)?;
   let mut polls = ix
      .loads_of(sink..sink + 1)
      .into_iter()
      .filter_map(|(site, _)| {
         let next = ix.function(site)?.steps().into_iter().find_map(|step| {
            match (step.op, step.native) {
               (_, Native::Arm64(Insn::Adrp { .. })) => None,
               (Op::Addr { target, .. }, _) if step.at > site && target != sink => Some(target),
               _ => None,
            }
         })?;
         poll_next(ix, next)
      })
      .collect::<Vec<_>>();
   polls.sort_unstable();
   polls.dedup();
   if polls.is_empty() {
      return Err("no gateway stream vtable follows the SocketSink".to_owned());
   }
   let streams = polls
      .into_iter()
      .map(|poll| {
         let slots = ix
            .image
            .pointers_to(poll)
            .into_iter()
            .filter(|&slot| {
               slot
                  .checked_sub(POLL_NEXT_SLOT)
                  .and_then(|table| poll_next(ix, table))
                  == Some(poll)
            })
            .collect();
         GatewayStream {
            poll_next: poll,
            slots,
         }
      })
      .collect();
   Ok(GatewayRecv { streams })
}

/// `(vtable, start_send, ok_tag)` of the `SocketSink` the gateway connect
/// boxes. Linux arm64 loads the anchor twice (the connect and its error path),
/// so every loading function is read and only one vtable may match.
fn sink(ix: &Index<'_>) -> Found<(usize, usize, u64)> {
   if ix.image.pointer_width != 8 {
      return Err("not a 64-bit image".to_owned());
   }
   let anchor = one("gateway adopt anchor", &ix.text(ADOPT_ANCHOR))?;
   let opens = ix.loaders(anchor..anchor + 1);
   if opens.is_empty() {
      return Err("gateway adopt anchor is never loaded".to_owned());
   }
   let panics = ix.text(START_SEND_PANIC);
   if panics.is_empty() {
      return Err("start_send panic string not found".to_owned());
   }

   let mut matches = opens
      .iter()
      .flat_map(Func::steps)
      .filter_map(|step| {
         let Op::Addr { target: vtable, .. } = step.op else {
            return None;
         };
         let start_send = start_send(ix, vtable)?;
         let steps = ix.func(start_send).ok()?.steps();
         steps
            .iter()
            .any(|step| matches!(step.op, Op::Addr { target, .. } if panics.contains(&target)))
            .then_some(())?;
         Some((vtable, start_send, ok_tag(ix, &steps)?))
      })
      .collect::<Vec<_>>();
   matches.sort_unstable();
   matches.dedup_by_key(|&mut (_, start_send, _)| start_send);
   one("SocketSink vtable", &matches)
}

/// The `Ok(())` niche tag, `u64::MAX - 1` or `u64::MAX`, that `start_send`
/// stores to its return slot.
fn ok_tag(ix: &Index<'_>, steps: &[Step]) -> Option<u64> {
   let regs = regs_of(ix, steps);
   let mut index = 0;
   let mut tag = None;
   flow::follow(ix.isa, steps, ix.isa.sret(), |step, holds| {
      let before = &regs[index];
      index += 1;
      let Op::Store {
         value,
         base,
         offset: 0,
         size: 8,
      } = step.op
      else {
         return;
      };
      let value = match value {
         Value::Imm(value) => Val::Imm(value),
         Value::Reg(reg) => before[usize::from(reg)],
      };
      if let Val::Imm(found @ (0xFFFF_FFFF_FFFF_FFFE | 0xFFFF_FFFF_FFFF_FFFF)) = value
         && holds(base)
      {
         tag.get_or_insert(found);
      }
   });
   tag
}

/// The words of a Rust vtable at `vtable`: drop, size, align, then methods.
fn vtable_words<const N: usize>(ix: &Index<'_>, vtable: usize) -> Option<[usize; N]> {
   if !vtable.is_multiple_of(8) {
      return None;
   }
   let mut words = [0; N];
   for (slot, word) in words.iter_mut().enumerate() {
      *word = ix.image.read_usize(vtable.checked_add(slot * 8)?)?;
   }
   let [_, size, align, ..] = words[..] else {
      return None;
   };
   ((0x20..=0x2000).contains(&size) && align.is_power_of_two() && align <= 64).then_some(words)
}

/// `start_send` of a `dyn Sink` vtable: `poll_ready`, `start_send`,
/// `poll_flush`, `poll_close`.
fn start_send(ix: &Index<'_>, vtable: usize) -> Option<usize> {
   let [
      drop_fn,
      _,
      _,
      poll_ready,
      start_send,
      poll_flush,
      poll_close,
   ] = vtable_words::<7>(ix, vtable)?;
   [drop_fn, poll_ready, start_send, poll_flush, poll_close]
      .into_iter()
      .all(|func| ix.image.is_function(func))
      .then_some(start_send)
}

/// `poll_next` of a `dyn Stream` vtable: `poll_next`, `size_hint`. Windows'
/// default `size_hint` is a leaf with no `.pdata` entry.
fn poll_next(ix: &Index<'_>, vtable: usize) -> Option<usize> {
   let [drop_fn, _, _, poll, size_hint] = vtable_words::<5>(ix, vtable)?;
   (ix.image.is_function(drop_fn) && ix.image.is_function(poll) && ix.image.is_code(size_hint))
      .then_some(poll)
}
