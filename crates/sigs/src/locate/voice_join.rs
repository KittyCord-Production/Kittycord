//! Voice channel join entry points for `ui.hook-voice-join-requests`.
//!
//! A sidebar voice channel click reaches one function that loads the
//! `"join voice"` label. From 2.0 that function starts the
//! `run<account_join_op_then<join_voice_channel_with>>` op itself, a few calls
//! up from the op (one more on macOS arm64), and takes the channel id as
//! `arg1`. Before 2.0 it calls a direct `join_voice_channel` function, two
//! calls up from its `account_op_async` op, which takes the channel id as
//! `arg4`. Either returns `()` and owns nothing, so returning early cancels
//! the join.

use std::collections::{
   BTreeSet,
   HashSet,
};

use crate::{
   Found,
   index::{
      Func,
      Index,
   },
   locate::stack_arity,
};

/// Prefix of the `run<account_join_op_then<join_voice_channel_with<...>>>`
/// type name, from 2.0.
const JOIN_VOICE_RUN_OP: &[u8] = b"discord_desktop_voice::voice::op_runner::run<discord_desktop_voice::voice::op_runner::account_join_op_then<discord_desktop_voice::voice::joins::join_voice_channel_with";
/// Prefix of the `account_op_async<join_voice_channel<...>>` type name, before
/// 2.0.
const JOIN_VOICE_OP: &[u8] =
   b"discord_desktop_voice::voice::op_runner::account_op_async<discord_desktop_voice::voice::joins::join_voice_channel";
/// Prefix of the `account_op_async<account_op_then<join_voice_channel<...>>>`
/// type name, before 2.0.
const JOIN_VOICE_THEN_OP: &[u8] =
   b"discord_desktop_voice::voice::op_runner::account_op_async<discord_desktop_voice::voice::op_runner::account_op_then<discord_desktop_voice::voice::joins::join_voice_channel";
/// The location string passed by user-initiated voice channel joins.
const JOIN_VOICE_LABEL: &[u8] = b"join voice";
/// Calls between the 2.0 op and the function loading the label: three on
/// Windows and Linux, four on macOS arm64.
const MAX_RUN_HOPS: usize = 4;
/// Maximum argument count forwarded by `runtime-desktop`'s join detour.
const MAX_JOIN_ARGS: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VoiceJoin {
   /// Join functions taking at most six arguments, with the target channel id
   /// at `channel_arg`.
   pub joins:       Vec<usize>,
   /// Argument index of the channel id: 1 from 2.0, 4 before.
   pub channel_arg: usize,
}

/// Locates the join functions a sidebar voice channel click reaches.
pub fn voice_join(ix: &Index<'_>) -> Found<VoiceJoin> {
   let labelled = ix
      .literal(JOIN_VOICE_LABEL)
      .iter()
      .map(|func| func.start)
      .collect::<HashSet<_>>();
   if labelled.is_empty() {
      return Err("no function loads the \"join voice\" label".to_owned());
   }

   let joins = run_joins(ix, &labelled)?;
   if !joins.is_empty() {
      return Ok(VoiceJoin {
         joins,
         channel_arg: 1,
      });
   }
   let joins = async_joins(ix, &labelled)?;
   if !joins.is_empty() {
      return Ok(VoiceJoin {
         joins,
         channel_arg: 4,
      });
   }
   Err("no \"join voice\" function reaches a join_voice_channel op".to_owned())
}

/// From 2.0, the functions loading the label found by walking up from the op,
/// stopping at each one.
fn run_joins(ix: &Index<'_>, labelled: &HashSet<usize>) -> Found<Vec<usize>> {
   let mut joins = BTreeSet::new();
   let mut seen = HashSet::new();
   let mut frontier = ix
      .literal(JOIN_VOICE_RUN_OP)
      .iter()
      .copied()
      .collect::<Vec<_>>();
   for _ in 0..MAX_RUN_HOPS {
      let mut next = Vec::new();
      for func in &frontier {
         for caller in func.callers().iter() {
            if !seen.insert(caller.start) {
               continue;
            }
            if labelled.contains(&caller.start) {
               check_arity(ix, caller)?;
               joins.insert(caller.start);
            } else {
               next.push(*caller);
            }
         }
      }
      frontier = next;
   }
   Ok(joins.into_iter().collect())
}

/// Before 2.0, `op -> builder -> join`, where the join's only caller loads
/// the label.
fn async_joins(ix: &Index<'_>, labelled: &HashSet<usize>) -> Found<Vec<usize>> {
   let mut joins = BTreeSet::new();
   for op in ix
      .literal(JOIN_VOICE_OP)
      .iter()
      .chain(ix.literal(JOIN_VOICE_THEN_OP).iter())
   {
      for builder in op.callers().iter() {
         for join in builder.callers().iter() {
            let parents = join.callers();
            if !parents
               .iter()
               .any(|parent| labelled.contains(&parent.start))
            {
               continue;
            }
            if parents.len() != 1 {
               return Err(format!(
                  "voice join at {:#x} has {} callers, refusing a shared target",
                  join.start,
                  parents.len()
               ));
            }
            check_arity(ix, join)?;
            joins.insert(join.start);
         }
      }
   }
   Ok(joins.into_iter().collect())
}

fn check_arity(ix: &Index<'_>, func: &Func<'_>) -> Found<()> {
   match stack_arity(ix, func) {
      Some(arity) if arity > MAX_JOIN_ARGS => {
         Err(format!(
            "voice join at {:#x} takes {arity} arguments, expected at most {MAX_JOIN_ARGS}",
            func.start
         ))
      },
      _ => Ok(()),
   }
}
