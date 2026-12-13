//! Desktop Phoenix's Tokio runtime context.
//!
//! Discord's HTTP futures register with the runtime of the thread polling them, so a Sunbird
//! thread that enters Discord's runtime (as `Handle::enter` does) can drive them while Discord's
//! workers turn the I/O and timer drivers.

use crate::{
   Found,
   one,
   index::{
      Func,
      Index,
      Op,
      Step,
      Value,
   },
   locate::abi::{
      Abi,
      Arg,
   },
};

/// `HandleCell::set_current` panics with this once entered `usize::MAX` deep.
const ENTER_DEPTH: &[u8] = b"reached max `enter` depth";
/// `try_current` and `try_set_current` are a context read and a clone or a call.
const WRAPPER_MOST: usize = 0x100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokioContext {
   pub try_current:     Current,
   /// `context::try_set_current(&scheduler::Handle)`: an `Option<SetCurrentGuard>` through the
   /// result slot, `u64::MAX` for none.
   pub try_set_current: usize,
}

/// How to read the calling thread's runtime handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Current {
   /// `Handle::try_current()`: a `Result<scheduler::Handle, TryCurrentError>` through the result
   /// slot, the handle's variant and `Arc` on success and tag 2 on error.
   Func(usize),
   /// Windows arm64 inlines `try_current` everywhere from 2.0.101557. `accessor()` returns the
   /// context thread-local or null once it is gone, whose `RefCell<Option<scheduler::Handle>>`
   /// keeps its borrow count at `borrow_at` and the handle's variant (2 for none) and `Arc` at
   /// `handle_at`.
   Accessor {
      accessor:  usize,
      borrow_at: usize,
      handle_at: usize,
   },
}

/// Finds the runtime context's entry points from `HandleCell::set_current`.
///
/// `try_set_current` is the small function that reads the context thread-local and then calls
/// `set_current`, and `try_current` the other small one that reads it first and clones the handle
/// with a callee `set_current` shares. 2.0.101557 inlines the thread-local read, see
/// [`inlined_context`].
pub fn tokio_context(ix: &Index<'_>) -> Found<TokioContext> {
   let context = entry_points(ix)?;
   if let Current::Func(current) = context.try_current {
      Abi::sret(&[]).check(ix, "try_current", current)?;
   }
   Abi::sret(&[Arg::Ptr]).check(ix, "try_set_current", context.try_set_current)?;
   Ok(context)
}

fn entry_points(ix: &Index<'_>) -> Found<TokioContext> {
   let setters = ix.literal(ENTER_DEPTH);
   if setters.is_empty() {
      return Err("no function loads the enter depth panic".to_owned());
   }
   let mut entered = Vec::new();
   let mut inlined = Vec::new();
   for setter in setters.iter() {
      for caller in setter.callers() {
         let calls = caller.calls();
         if caller.size() > WRAPPER_MOST || calls.len() > 4 {
            continue;
         }
         // arm64 adds calls to outlined compares and copies after it.
         if calls.get(1) == Some(&setter.start) {
            entered.push((caller, calls[0], *setter));
         } else if calls.first() == Some(&setter.start)
            && let Some(&init) = calls.get(1)
         {
            inlined.push((caller, init, setter.start));
         }
      }
   }
   if entered.is_empty() {
      return inlined_context(ix, inlined);
   }
   entered.sort_by_key(|(func, ..)| func.start);
   entered.dedup_by_key(|(func, ..)| func.start);
   let (try_set_current, context, setter) = match <[_; 1]>::try_from(entered) {
      Ok([only]) => only,
      Err(found) => {
         return Err(format!(
            "{} small callers of set_current read a thread-local first",
            found.len()
         ));
      },
   };
   let shared = setter.calls();
   let current = ix
      .func(context)?
      .callers()
      .filter(|func| {
         let calls = func.calls();
         func.start != try_set_current.start
            && func.size() <= WRAPPER_MOST
            && calls.first() == Some(&context)
            && calls.len() <= 4
            && calls[1..].iter().any(|callee| *callee != context && shared.contains(callee))
      })
      .one("try_current")?;
   Ok(TokioContext {
      try_current:     Current::Func(current.start),
      try_set_current: try_set_current.start,
   })
}

/// The entry points once the context's thread-local read is inlined.
///
/// `try_set_current` calls `set_current` first, then the thread-local's lazy initializer when
/// the context is not yet registered. `try_current` is the other small reader of that same
/// thread-local, registered with the same key or through an accessor that is, that never
/// enters, stores [`NO_RUNTIME`] as its result's tag and clones the handle's `Arc` atomically.
fn inlined_context(
   ix: &Index<'_>,
   mut entered: Vec<(Func<'_>, usize, usize)>,
) -> Found<TokioContext> {
   entered.sort_by_key(|(func, ..)| func.start);
   entered.dedup_by_key(|(func, ..)| func.start);
   let (try_set_current, init, setter) = match <[_; 1]>::try_from(entered) {
      Ok([only]) => only,
      Err(found) => {
         return Err(format!(
            "{} small callers of set_current read a thread-local first",
            found.len()
         ));
      },
   };
   let key = init_key(ix, &try_set_current, init).ok_or("try_set_current registers no key")?;
   let readers = ix.func(init)?.callers().filter(|func| {
      func.start != try_set_current.start
         && func.size() <= WRAPPER_MOST
         && init_key(ix, func, init) == Some(key)
   });
   // Windows arm64 keeps the read in an accessor `try_current` calls first.
   let accessors = readers.iter().map(|func| func.start).collect::<Vec<_>>();
   let called = readers
      .callers()
      .filter(|func| func.calls().first().is_some_and(|first| accessors.contains(first)));
   let mut currents = readers
      .iter()
      .chain(called.iter())
      .filter(|func| {
         func.size() <= WRAPPER_MOST
            && !func.calls().contains(&setter)
            && clones_on_success(&func.steps())
      })
      .copied()
      .collect::<Vec<_>>();
   currents.dedup_by_key(|func| func.start);
   let try_current = if currents.is_empty() {
      accessor(ix, &try_set_current, &readers.iter().copied().collect::<Vec<_>>(), setter)?
   } else {
      one("try_current", &currents).map(|current| Current::Func(current.start))?
   };
   Ok(TokioContext {
      try_current,
      try_set_current: try_set_current.start,
   })
}

/// [`Current::Accessor`]: the reader that computes the same thread-local slot as
/// `try_set_current` and returns it, with the handle cell's layout `set_current` reads:
///
/// ```text
/// set_current(cx, handle): ldr x9, [x0, borrow]; cbnz x9, panic; mov x20, x0; ..
///                          ldp tag, arc, [x20, handle]
/// ```
fn accessor(
   ix: &Index<'_>,
   try_set_current: &Func<'_>,
   readers: &[Func<'_>],
   setter: usize,
) -> Found<Current> {
   let (global, offset, _) =
      tls_slot(&try_set_current.steps()).ok_or("try_set_current reads no context slot")?;
   let slot = (global, offset);
   let ret = ix.isa.ret();
   // The other readers inline `try_current`'s callers; the accessor only returns the slot.
   let found = readers
      .iter()
      .filter(|func| {
         let steps = func.steps();
         let Some((global, offset, held)) = tls_slot(&steps) else {
            return false;
         };
         // Past the state byte's test, the fast path hands the slot back untouched.
         let Some(tested) = steps
            .iter()
            .position(|step| matches!(step.op, Op::Load { base, size: 1, .. } if base == held))
         else {
            return false;
         };
         let fast = steps
            .get(tested + 2..)
            .unwrap_or_default()
            .iter()
            .take_while(|step| step.op != Op::Ret)
            .collect::<Vec<_>>();
         let touches = |op: Op| match op {
            Op::Call(_) => true,
            Op::Load { base, .. } | Op::Store { base, .. } => base == held,
            _ => false,
         };
         (global, offset) == slot
            && func.calls().len() == 1
            && fast.iter().any(|step| step.op == Op::Move { dst: ret, src: held })
            && !fast.iter().any(|step| touches(step.op))
      })
      .copied()
      .collect::<Vec<_>>();
   let accessor = one("context accessor", &found)?;
   let cx = ix.isa.arg(0).ok_or("no argument register")?;
   let steps = ix.func(setter)?.steps();
   let borrow_at = steps
      .iter()
      .take(12)
      .find_map(|step| match step.op {
         Op::Load { base, offset, size: 8, .. } if base == cx => usize::try_from(offset).ok(),
         _ => None,
      })
      .ok_or("set_current reads no borrow count")?;
   let kept = steps
      .iter()
      .find_map(|step| match step.op {
         Op::Move { dst, src } if src == cx => Some(dst),
         _ => None,
      })
      .ok_or("set_current keeps no context")?;
   let handle_at = steps
      .iter()
      .find_map(|step| match step.op {
         Op::LoadPair { base, offset, size: 8, .. } if base == kept => usize::try_from(offset).ok(),
         _ => None,
      })
      .ok_or("set_current reads no handle")?;
   if handle_at != borrow_at + 8 {
      return Err(format!("context borrow at {borrow_at:#x} and handle at {handle_at:#x}"));
   }
   Ok(Current::Accessor {
      accessor: accessor.start,
      borrow_at,
      handle_at,
   })
}

/// The thread-local slot `steps` compute first, and the register holding it: the TLS index
/// global, then the offsets added to the thread's block, up to the state byte's load.
fn tls_slot(steps: &[Step]) -> Option<(usize, isize, crate::index::Reg)> {
   const HEAD: usize = 16;
   let mut global = None;
   let mut offset = 0;
   let mut held = None;
   for step in steps.iter().take(HEAD) {
      match step.op {
         Op::Global {
            target,
            store: false,
         } if global.is_none() => global = Some(target),
         Op::Offset {
            reg, offset: more, ..
         } if global.is_some() => {
            offset += more;
            held = Some(reg);
         },
         Op::Load { size: 1, .. } if global.is_some() => return Some((global?, offset, held?)),
         _ => {},
      }
   }
   None
}

/// The key `func` registers its thread-local with: the last address loaded into the
/// initializer's second argument, or the last global read, before it calls `init`.
fn init_key(ix: &Index<'_>, func: &Func<'_>, init: usize) -> Option<usize> {
   let key_arg = ix.isa.arg(1)?;
   let mut last = None;
   for step in func.steps() {
      match step.op {
         Op::Addr { reg, target } if reg == key_arg => last = Some(target),
         Op::Global {
            target,
            store: false,
         } => last = Some(target),
         Op::Call(callee) if callee == init => return last,
         _ => {},
      }
   }
   None
}

/// `Handle::try_current()`'s error tag.
const NO_RUNTIME: u64 = 2;

/// Whether `steps` store [`NO_RUNTIME`] as an 8-byte tag at a result's start and touch a count
/// atomically.
fn clones_on_success(steps: &[Step]) -> bool {
   let mut imms = [None; 32];
   let mut tags = false;
   for step in steps {
      match step.op {
         Op::Imm { reg, value } => imms[usize::from(reg) % 32] = Some(value),
         Op::Store {
            value,
            offset: 0,
            size: 8,
            ..
         } => {
            let stored = match value {
               Value::Imm(imm) => Some(imm),
               Value::Reg(reg) => imms[usize::from(reg) % 32],
            };
            tags |= stored == Some(NO_RUNTIME);
         },
         _ => {},
      }
   }
   tags && steps.iter().any(|step| matches!(step.op, Op::Atomic { .. }))
}
