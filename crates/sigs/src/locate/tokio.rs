//! Desktop Phoenix's Tokio runtime context.
//!
//! Discord's HTTP futures register with the runtime of the thread polling them, so a Sunbird
//! thread that enters Discord's runtime (as `Handle::enter` does) can drive them while Discord's
//! workers turn the I/O and timer drivers.

use crate::{
   Found,
   index::Index,
};

/// `HandleCell::set_current` panics with this once entered `usize::MAX` deep.
const ENTER_DEPTH: &[u8] = b"reached max `enter` depth";
/// `try_current` and `try_set_current` are a context read and a clone or a call.
const WRAPPER_MOST: usize = 0x100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokioContext {
   /// `Handle::try_current()`: a `Result<scheduler::Handle, TryCurrentError>` through the result
   /// slot, the handle's variant and `Arc` on success and tag 2 on error.
   pub try_current:     usize,
   /// `context::try_set_current(&scheduler::Handle)`: an `Option<SetCurrentGuard>` through the
   /// result slot, `u64::MAX` for none.
   pub try_set_current: usize,
}

/// Finds the runtime context's entry points from `HandleCell::set_current`.
///
/// `try_set_current` is the small function that reads the context thread-local and then calls
/// `set_current`, and `try_current` the other small one that reads it first and clones the handle
/// with a callee `set_current` shares.
pub fn tokio_context(ix: &Index<'_>) -> Found<TokioContext> {
   let setters = ix.literal(ENTER_DEPTH);
   if setters.is_empty() {
      return Err("no function loads the enter depth panic".to_owned());
   }
   let mut entered = Vec::new();
   for setter in setters.iter() {
      for caller in setter.callers() {
         let calls = caller.calls();
         // arm64 adds calls to outlined compares and copies after it.
         if caller.size() <= WRAPPER_MOST && calls.len() <= 4 && calls.get(1) == Some(&setter.start)
         {
            entered.push((caller, calls[0], *setter));
         }
      }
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
      try_current:     current.start,
      try_set_current: try_set_current.start,
   })
}
