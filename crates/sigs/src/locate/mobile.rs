//! Locators for the Android and iOS hosts, one Rust tree.

use memchr::memmem;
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
      flow,
   },
   locate::CodePatch,
   one,
};

/// The access gate's two evaluators, which open it when both return
/// `Some(true)`. They share a body: compare the gate state with 2, read a
/// flag byte off the first argument, and return 2 (`None`) early.
pub fn access_gate(ix: &Index<'_>) -> Found<[usize; 2]> {
   const HEAD: usize = 14;
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let ret = ix.isa.ret();
   let shaped = |head: &[Step]| {
      if !head.iter().any(|step| matches!(step.op, Op::Cmp { value: 2, .. })) {
         return false;
      }
      let mut flags = vec![false; head.len()];
      flow::walk(ix.isa, head, |at, step, regs| {
         flags[at] = match step.op {
            Op::Load { base, size: 1, .. } => base == this,
            // Past 4095 the flag's offset goes in a register.
            Op::LoadIndexed {
               base,
               index,
               size: 1,
               ..
            } => base == this && matches!(regs[usize::from(index)], flow::Val::Imm(_)),
            _ => false,
         };
      });
      let mut steps = head.iter().zip(flags);
      steps.any(|(step, _)| matches!(step.op, Op::Cmp { value: 2, .. }))
         && steps.any(|(_, flag)| flag)
         && steps.any(|(step, _)| matches!(step.op, Op::Imm { reg, value: 2 } if reg == ret))
         && steps.next().map(|(step, _)| step.op) == Some(Op::Ret)
   };
   let mut evaluators = ix
      .heads(HEAD, shaped)
      .into_iter()
      .map(|func| func.start)
      .collect::<Vec<usize>>();
   evaluators.sort_unstable();
   match evaluators[..] {
      [first, second] => Ok([first, second]),
      _ => {
         Err(format!(
            "access gate matched {} evaluators",
            evaluators.len()
         ))
      },
   }
}

/// The host's client-access evaluator.
///
/// It returns `None` (2) early while the gate state is unset, then reads the
/// `2026-11-phoenix-app-access` experiment and returns `Some(allowed)`. The
/// patcher rewrites it to return `Some(true)` on disk, and the Android runtime
/// hooks it in memory, so this reads the same function on both.
///
/// Through 359201 the body loaded the experiment name as a `{ptr, len}` table
/// slot, 359206 built that slice from the string inline. 359211 looks the
/// experiment up by id with no load of the name, so the name no longer reaches
/// the evaluator and [`by_prelude`] matches it by its guard prelude instead.
pub fn access_evaluator(ix: &Index<'_>) -> Found<usize> {
   const EXPERIMENT: &[u8] = b"2026-11-phoenix-app-access";
   let width = ix.image.pointer_width;
   let mut sites = Vec::new();
   for string in ix.image.find_data(EXPERIMENT) {
      let target = (string as u64).to_le_bytes();
      let slots = ix
         .image
         .segments
         .iter()
         .filter(|segment| !segment.executable)
         .flat_map(|segment| {
            memmem::find_iter(&segment.bytes, &target[..width])
               .map(|at| segment.addr + at)
               .collect::<Vec<usize>>()
         })
         .filter(|slot| {
            slot % width == 0 && ix.image.read_usize(slot + width) == Some(EXPERIMENT.len())
         });
      for slot in slots {
         sites.extend(
            ix.loads_of(slot..slot + 1)
               .into_iter()
               .map(|(site, _)| site),
         );
      }
      sites.extend(
         ix.loads_of(string..string + 1)
            .into_iter()
            .map(|(site, _)| site),
      );
   }
   let mut funcs = sites
      .into_iter()
      .filter_map(|site| ix.function(site))
      .filter(|func| returns_none_early(ix, func))
      .map(|func| func.start)
      .collect::<Vec<usize>>();
   funcs.sort_unstable();
   funcs.dedup();
   match funcs[..] {
      [func] => Ok(func),
      [] => by_prelude(ix),
      _ => Err(format!("access evaluator matched {} functions", funcs.len())),
   }
}

/// Finds the client-access evaluator by shape for builds whose evaluator no
/// longer loads the experiment name (359211 and later).
///
/// A small dispatcher enters on the gate-state guard, forwards to the evaluator,
/// and maps its result. The evaluator opens with a frame push, does the
/// experiment lookup, and returns `None` while the gate state is unset, so the
/// dispatcher's entry guard finds the dispatcher and its one call names the
/// evaluator. The patcher's on-disk rewrite and the runtime hook both target the
/// evaluator, matching what the name anchor returned on earlier builds.
fn by_prelude(ix: &Index<'_>) -> Found<usize> {
   let arg0 = ix.isa.arg(0).ok_or("no first argument register")?;
   // Thumb leaves its compares undecoded, so the arm64 override check (`cmn x,
   // #1`, a compare with the wrapped -1) has no Thumb counterpart here.
   let entry_guard = move |steps: &[Step]| match ix.isa {
      Isa::Aarch64 => {
         let gate = matches!(steps.first().map(|step| step.op), Some(Op::Load { base, size: 8, .. }) if base == arg0)
            && matches!(steps.get(1).map(|step| step.op), Some(Op::Cmp { value: 2, .. }))
            && matches!(steps.get(2).map(|step| step.op), Some(Op::Branch(_)));
         let over = steps.windows(2).any(|pair| {
            matches!(pair[0].op, Op::Cmp { value, .. } if value == u64::MAX)
               && matches!(pair[1].op, Op::Branch(_))
         });
         gate && over
      },
      Isa::Thumb2 => {
         matches!(steps.first().map(|step| step.op), Some(Op::Imm { .. }))
            && matches!(steps.get(1).map(|step| step.op), Some(Op::LoadIndexed { base, size: 4, .. }) if base == arg0)
      },
      #[cfg(desktop_locators)]
      Isa::X86_64 { .. } => false,
   };
   let is_evaluator = |start: usize| {
      ix.function(start).is_some_and(|func| {
         let steps = func.steps();
         let head = steps.iter().take(28);
         let reads_arg0 = head.clone().any(|step| {
            matches!(step.op, Op::Load { base, .. } | Op::LoadIndexed { base, .. } if base == arg0)
         });
         let returns_none = steps.iter().any(|step| matches!(step.op, Op::Imm { reg, value: 2 } if reg == ix.isa.ret()));
         reads_arg0 && returns_none
      })
   };
   let mut funcs = ix
      .heads(12, entry_guard)
      .into_iter()
      .filter(|dispatcher| returns_none_early(ix, dispatcher))
      .filter_map(|dispatcher| dispatcher.calls().into_iter().find(|&callee| is_evaluator(callee)))
      .collect::<Vec<usize>>();
   funcs.sort_unstable();
   funcs.dedup();
   match funcs[..] {
      [func] => Ok(func),
      _ => Err(format!("access evaluator matched {} functions", funcs.len())),
   }
}

/// Whether `func`'s first steps, before any call, return `mov <ret>, #2;
/// ret` inline (Thumb-2 skips over it) or branch to it (arm64 keeps it past
/// the body).
fn returns_none_early(ix: &Index<'_>, func: &Func<'_>) -> bool {
   const HEAD: usize = 24;
   let ret = ix.isa.ret();
   let steps = func.steps();
   let none = |at: usize| {
      matches!(steps[at].op, Op::Imm { reg, value: 2 } if reg == ret)
         && steps.get(at + 1).is_some_and(|next| next.op == Op::Ret)
   };
   let head = steps
      .iter()
      .take(HEAD)
      .take_while(|step| !matches!(step.op, Op::Call(_)))
      .count();
   (0..head).any(|at| {
      none(at)
         || matches!(steps[at].op, Op::Branch(target)
            if steps.iter().position(|step| step.at == target).is_some_and(none))
   })
}

/// The iOS build expiry check, which writes `Valid` (0), `ExpiringSoon` (1)
/// or `Expired` (2) to its `sret` return slot.
///
/// Anchored from the disconnect helper that logs `"build expired:
/// disconnecting"`: its first call is the expiry coordinator, which evaluates
/// the current status into its own `sret` slot by calling this leaf evaluator.
pub fn build_expiry(ix: &Index<'_>) -> Found<usize> {
   let disconnect = ix
      .literal(b"build expired: disconnecting")
      .one("build expiry disconnect")?;
   let check = disconnect.call(0)?;
   let sret = ix.isa.sret();
   let mut forwarded = Vec::new();
   flow::follow(ix.isa, &check.flat_steps(), sret, |step, holds| {
      if let Op::Call(target) = step.op
         && holds(sret)
      {
         forwarded.push(target);
      }
   });
   forwarded.sort_unstable();
   forwarded.dedup();
   let evaluator = if forwarded.is_empty() {
      // If the coordinator stops forwarding its own `sret` directly (for
      // example by evaluating into a stack temp), pick the unique leaf callee
      // that writes a discriminant to `[sret]`.
      let mut leaves = check.calls();
      leaves.sort_unstable();
      leaves.dedup();
      leaves.retain(|&target| {
         ix.func(target)
            .is_ok_and(|func| is_leaf(&func) && writes_discriminant(ix, &func))
      });
      one("build expiry check", &leaves)?
   } else {
      one("build expiry check", &forwarded)?
   };
   let func = ix.func(evaluator)?;
   if !writes_discriminant(ix, &func) {
      return Err(format!(
         "build expiry check at {evaluator:#x} does not write its return slot"
      ));
   }
   Ok(evaluator)
}

fn is_leaf(func: &Func<'_>) -> bool {
   func.calls().is_empty() && !func.steps().iter().any(flow::calls)
}

/// Whether `func` stores a 1- or 4-byte discriminant at offset 0 of its `sret`
/// slot (matching the `str wzr, [x8]; ret` patch).
fn writes_discriminant(ix: &Index<'_>, func: &Func<'_>) -> bool {
   let sret = ix.isa.sret();
   let mut writes = false;
   flow::follow(ix.isa, &func.flat_steps(), sret, |step, holds| {
      match step.op {
         Op::Store {
            base,
            offset: 0,
            size: 1 | 4,
            ..
         }
         | Op::StorePair {
            base,
            offset: 0,
            size: 4,
            ..
         } if holds(base) => writes = true,
         _ => {},
      }
   });
   writes
}

const NOP: u32 = 0xD503_201F;

/// The media viewer's gate on its favorite star.
///
/// The gate skips still images (kind 0, not animated) and plain videos
/// (kind 1) and flags GIF videos (kind 2). Patching both skips to `nop` and
/// the flag to `kind >= 1` gives them the star, plain videos saved as videos.
/// On already patched code every patch's shipped bytes equal its patched ones.
pub fn viewer_star(ix: &Index<'_>) -> Found<[CodePatch; 4]> {
   if ix.isa != Isa::Aarch64 {
      return Err("the viewer star patches are arm64 code".to_owned());
   }
   let word = |at: usize| {
      ix.image
         .read_u32(at)
         .ok_or_else(|| format!("{at:#x} is unmapped"))
   };
   let viewer = ix.literal(b"viewer-favorite").one("media viewer star")?;
   let steps = viewer.steps();
   let star = steps
      .iter()
      .find_map(|s| {
         match s.op {
            Op::Addr { target, .. } if ix.image.read(target, 15) == Some(b"viewer-favorite") => {
               Some(s.at)
            },
            _ => None,
         }
      })
      .ok_or("media viewer star is not an address load")?;
   // 358204 moved the gate into a function the viewer calls before the star.
   let callees = steps.iter().filter_map(|s| {
      match s.op {
         Op::Call(target) if s.at < star => ix.func(target).ok().map(|func| func.steps()),
         _ => None,
      }
   });
   let bodies = callees.collect::<Vec<_>>();
   let gates = star_gates(&steps, Some((ix.isa.sp(), star)))
      .map(|gate| (None, gate))
      .chain(
         bodies
            .iter()
            .enumerate()
            .flat_map(|(at, body)| star_gates(body, None).map(move |gate| (Some(at), gate))),
      )
      .collect::<Vec<_>>();
   let (body, (kind, merge, video, still)) = one("media viewer star gate", &gates)?;
   let body = body.map_or(&steps, |at| &bodies[at]);
   let (cmp, cset) = video_flag(ix, &body[merge..], kind)?;
   let video = match video {
      VideoSkip::Taken(at) => CodePatch::at(ix, at, &NOP.to_le_bytes())?,
      // `b.ne merge` with its condition set to `al` always takes it.
      VideoSkip::Around(at) => CodePatch::at(ix, at, &((word(at)? & !0xF) | 0xE).to_le_bytes())?,
   };
   // `subs wzr, wK, #imm`: imm12 sits at bits 10..22.
   let cmp_one = (word(cmp)? & !(0xFFF << 10)) | (1 << 10);
   // `cset wV, eq` is `csinc wV, wzr, wzr, ne`; `hs` inverts to `lo` (3).
   let cset_hs = (word(cset)? & !(0xF << 12)) | (3 << 12);
   // The flag first, so a video never reaches the star before it is one.
   Ok([
      CodePatch::at(ix, cmp, &cmp_one.to_le_bytes())?,
      CodePatch::at(ix, cset, &cset_hs.to_le_bytes())?,
      video,
      CodePatch::at(ix, still, &NOP.to_le_bytes())?,
   ])
}

/// How the video arm of [`viewer_star`]'s gate skips plain videos.
#[derive(Clone, Copy)]
enum VideoSkip {
   /// `b.eq none; b merge`
   Taken(usize),
   /// `b.ne merge; b none`
   Around(usize),
}

/// The kind tests of [`viewer_star`]'s gate, as `(kind register, merge's
/// index in steps, video skip, still skip)`. Inline, `frame` holds the stack
/// pointer the kinds are read from and the star load the gate precedes.
fn star_gates(
   steps: &[Step],
   frame: Option<(Reg, usize)>,
) -> impl Iterator<Item = (Reg, usize, VideoSkip, usize)> {
   let index_of = |at: usize| steps.iter().position(|s| s.at == at);
   // The same register, or one copied from the other before `end`.
   let same = move |one: Reg, other: Reg, end: usize| {
      one == other
         || steps[..end].iter().any(|s| {
            matches!(s.op, Op::Move { dst, src } if (dst, src) == (one, other) || (dst, src) == (other, one))
         })
   };
   steps.iter().enumerate().filter_map(move |(at, step)| {
      let Op::Load {
         reg: kind,
         base,
         offset,
         size: 1,
      } = step.op
      else {
         return None;
      };
      if frame.is_some_and(|(sp, _)| base != sp) {
         return None;
      }
      // Register copies may sit between the load and its test.
      let test = steps[at + 1..]
         .iter()
         .position(|s| !matches!(s.op, Op::Move { .. }))?
         + at
         + 1;
      let Native::Arm64(Insn::Cbz {
         rt,
         nonzero: false,
         target: image,
      }) = steps[test].native
      else {
         return None;
      };
      if rt != kind {
         return None;
      }
      // The video arm: `cmp wK, #1; b.eq none; ...; b merge` or
      // `cmp wK, #1; b.ne merge; b none`.
      let rest = &steps[test + 1..(test + 12).min(steps.len())];
      let cmp = rest
         .iter()
         .take(6)
         .position(|s| matches!(s.op, Op::Cmp { reg, value: 1 } if reg == kind))?;
      let branch = rest[cmp + 1..]
         .iter()
         .position(|s| !matches!(s.op, Op::Load { .. } | Op::LoadPair { .. }))?
         + cmp
         + 1;
      let video = rest[branch];
      let after = &rest[branch + 1..];
      let (none, merge, skip) = match video.native {
         // `b.eq none`, or the `nop` [`viewer_star`] puts there.
         Native::Arm64(Insn::BCond { cond: 0, .. } | Insn::Other(NOP)) => {
            let Op::Jump(jump) = after
               .iter()
               .find(|s| matches!(s.op, Op::Jump(_) | Op::Branch(_) | Op::Call(_)))?
               .op
            else {
               return None;
            };
            let none = match video.native {
               Native::Arm64(Insn::BCond { target, .. }) => Some(target),
               _ => None,
            };
            (none, jump, VideoSkip::Taken(video.at))
         },
         // `b.ne merge`, or `b.al merge` once patched.
         Native::Arm64(Insn::BCond {
            cond: 1 | 0xE,
            target,
         }) => {
            let Op::Jump(jump) = after.first()?.op else {
               return None;
            };
            (Some(jump), target, VideoSkip::Around(video.at))
         },
         _ => return None,
      };
      let image = index_of(image)?;
      let (animated_base, below, still) = still_skip(&steps[image..], none)?;
      let still_at = index_of(still)?;
      let merged = index_of(merge)?;
      let falls = merged > still_at
         && !steps[still_at + 1..merged]
            .iter()
            .any(|s| matches!(s.op, Op::Jump(_) | Op::Branch(_) | Op::Call(_)));
      (same(base, animated_base, image)
         && (below + 8..=below + 9).contains(&offset)
         && falls
         && frame.is_none_or(|(_, star)| merge < star))
         .then_some((kind, merged, skip, still))
   })
}

/// The image arm of [`viewer_star`]'s gate, which tests the animated byte
/// just below the kind and skips stills to `none` (or holds the patched
/// `nop`), as `(the byte's base, its offset, the skip)`.
fn still_skip(arm: &[Step], none: Option<usize>) -> Option<(Reg, isize, usize)> {
   let (animated, base, below) = arm.iter().take(2).find_map(|s| {
      match s.op {
         Op::Load {
            reg,
            base,
            offset,
            size: 1,
         } => Some((reg, base, offset)),
         _ => None,
      }
   })?;
   let still = arm.iter().take(10).position(|s| {
      match s.native {
         Native::Arm64(Insn::BCond { cond: 1, target }) => Some(target) == none,
         Native::Arm64(
            Insn::Cbz {
               rt,
               nonzero: false,
               target,
            }
            | Insn::Tbz {
               rt,
               bit: 0,
               nonzero: false,
               target,
            },
         ) => rt == animated && Some(target) == none,
         _ => false,
      }
   });
   let still = still.or_else(|| {
      arm.iter()
         .take(10)
         .position(|s| matches!(s.native, Native::Arm64(Insn::Other(NOP))))
   })?;
   let tests = !matches!(arm[still].native, Native::Arm64(Insn::BCond { .. }))
      || arm[..still]
         .iter()
         .any(|s| matches!(s.op, Op::Cmp { reg, value: 1 } if reg == animated));
   tests.then_some((base, below, arm[still].at))
}

/// `cmp wK, #2; ...; cset wV, eq` with no other flag reader before the next
/// call, as `(cmp, cset)`, else the `cmp wK, #1; ...; cset wV, hs` it is
/// patched to.
fn video_flag(ix: &Index<'_>, steps: &[Step], kind: u8) -> Found<(usize, usize)> {
   let flag = |value: u64, cond: u32| {
      let cset = move |s: &Step| {
         ix.image
            .read_u32(s.at)
            .is_some_and(|w| w & !0x1F == 0x1A9F_07E0 | (cond << 12))
      };
      steps
         .iter()
         .enumerate()
         .filter_map(|(at, s)| {
            if !matches!(s.op, Op::Cmp { reg, value: imm } if reg == kind && imm == value) {
               return None;
            }
            let set = steps.get(at + 1..at + 4)?.iter().position(cset)? + at + 1;
            let call = steps[set..]
               .iter()
               .position(|s| matches!(s.op, Op::Call(_)))?
               + set;
            let reads_flags = steps[at + 1..call]
               .iter()
               .any(|s| matches!(s.op, Op::Branch(_)) || (s.at != steps[set].at && cset(s)));
            (!reads_flags).then_some((s.at, steps[set].at))
         })
         .collect::<Vec<_>>()
   };
   let stock = flag(2, 1);
   let found = if stock.is_empty() { flag(1, 3) } else { stock };
   one("media viewer video flag", &found)
}
